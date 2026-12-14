import type { Api } from "../api";
import type { License, LicenseSeen, NodeSize, NoLicense, NotTaken, Reporting, UsageReport } from "../types/license";
import { ahead, ago, type World } from "./state";
import { read, write, type Ctx } from "./answer";

const notTaken: NotTaken = { failure: "invalid", reason: "the text is not a license this cluster takes", why: "not-a-license" };
const noLicense: NoLicense = { failure: "missing", reason: "the cluster has no license" };

function seen(world: World): LicenseSeen {
  return world.cluster === undefined ? world.license : { cluster: world.cluster, ...world.license };
}

function made(world: World): License {
  const license: License = {
    id: "9b1e4c7a2f6d4e0b8c3a5f7e1d2b4c6a",
    licensee: "Acme GmbH",
    issued: ago(0),
    expires: ahead(365 * 86400),
    grace: 14,
    terms: "small-company",
    features: ["usage-reports-opt-out"],
  };
  if (world.cluster !== undefined) license.cluster = world.cluster;
  return license;
}

const kindOrder: Record<NodeSize["kind"], number> = { control: 0, worker: 1, ingress: 2 };

function byKindThenSize(one: NodeSize, other: NodeSize): number {
  const said = (value: number | undefined) => (value === undefined ? -1 : value);
  return kindOrder[one.kind] - kindOrder[other.kind] || said(one.cpus) - said(other.cpus) || said(one.memory) - said(other.memory);
}

function report(world: World): UsageReport {
  const license = world.license;
  const workers = world.members.flatMap((member) => (member.kind === "worker" ? [member] : []));
  const nodes: NodeSize[] = [
    ...world.controls.map((): NodeSize => ({ kind: "control" })),
    ...world.members.map((member): NodeSize => {
      if (member.kind === "ingress") return { kind: "ingress" };
      const node: NodeSize = { kind: "worker" };
      if (member.cpus !== undefined) node.cpus = member.cpus;
      if (member.memoryTotal !== undefined) node.memory = member.memoryTotal;
      return node;
    }),
  ].sort(byKindThenSize);
  return {
    format: 1,
    cluster: world.cluster ?? "",
    release: "0.0.0-dev",
    commit: "0000000000000000000000000000000000000000",
    sent: new Date().toISOString(),
    license: license.state === "none" || license.state === "rejected" ? { state: license.state } : { state: license.state, id: license.license.id, licensee: license.license.licensee, features: license.license.features },
    nodes,
    controls: world.controls.length,
    workers: workers.length,
    ingress: world.members.length - workers.length,
    workerCpus: workers.reduce((sum, member) => sum + (member.cpus ?? 0), 0),
    workerMemory: workers.reduce((sum, member) => sum + (member.memoryTotal ?? 0), 0),
    machines: world.machines.length,
    machineCpus: world.machines.reduce((sum, machine) => sum + machine.shape.cpus, 0),
    machineMemory: world.machines.reduce((sum, machine) => sum + machine.shape.memory, 0),
    disks: world.disks.length,
    networks: world.networks.length,
    points: world.points.length,
  };
}

function reporting(world: World): Reporting {
  const license = world.license;
  const allowed = license.state !== "none" && license.state !== "rejected" && license.license.features.includes("usage-reports-opt-out");
  const because = world.cluster === undefined ? "no-cluster-id" : !world.reportsOff ? "not-turned-off" : allowed ? "turned-off" : "no-opt-out";
  const out: Reporting = { sent: because === "not-turned-off" || because === "no-opt-out", because };
  if (world.lastReport !== undefined) out.last = world.lastReport;
  if (world.cluster !== undefined) out.next = report(world);
  return out;
}

export function licenseArea(ctx: Ctx): Api["license"] {
  return {
    install: (request) =>
      write(ctx, (world) => {
        if (!request.text.trim().startsWith("virtax-lic1_")) return notTaken;
        world.license = { state: "valid", license: made(world) };
        return seen(world);
      }),
    get: () => read(ctx, seen),
    remove: () =>
      write(ctx, (world) => {
        if (world.license.state === "none") return noLicense;
        world.license = { state: "none" };
        return seen(world);
      }),
  };
}

export function usageReportsArea(ctx: Ctx): Api["usageReports"] {
  return {
    get: () => read(ctx, reporting),
  };
}
