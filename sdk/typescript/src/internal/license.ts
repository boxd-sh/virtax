import type { Feature, License, LicenseSeen, Licenses, Rejection, Terms } from "../license.js";
import type { NodeKind } from "../node.js";
import type { Because, NodeSize, ReportLicense, Reporting, UsageReport, UsageReports } from "../usage.js";
import { present, time, word } from "./convert.js";
import type { Wire } from "./wire.js";

type W = Record<string, any>;

const held = ["valid", "expiring_soon", "grace", "expired"] as const;

function given(value: unknown): value is string {
  return typeof value === "string" && value !== "";
}

function features(wire: unknown): Feature[] {
  return ((wire as unknown[] | undefined) ?? []).map((one) => word(one, "feature") as Feature);
}

function licenseOut(wire: W): License {
  return {
    id: wire["id"] ?? "",
    licensee: wire["licensee"] ?? "",
    issued: time(wire["issued"]),
    expires: time(wire["expires"]),
    grace: wire["grace"] ?? 0,
    ...(given(wire["terms"]) ? { terms: word(wire["terms"], "terms") as Terms } : {}),
    ...(given(wire["cluster"]) ? { cluster: wire["cluster"] } : {}),
    features: features(wire["features"]),
  };
}

export function seenOut(wire: W): LicenseSeen {
  const cluster = given(wire["cluster"]) ? { cluster: wire["cluster"] as string } : {};
  const state: string | undefined = wire["state"];
  if (state === "rejected") return { ...cluster, state: "rejected", why: word(wire["rejected"]?.["why"], "rejection") as Rejection };
  if (state !== undefined && (held as readonly string[]).includes(state)) {
    return { ...cluster, state: state.replaceAll("_", "-") as "valid", license: licenseOut(wire[state]?.["license"] ?? {}) };
  }
  return { ...cluster, state: "none" };
}

export class Licenses$ implements Licenses {
  constructor(private readonly wire: Wire) {}

  async install(request: { text: string }): Promise<LicenseSeen> {
    return seenOut(await this.wire.unary("License", "Install", { text: request.text }));
  }

  async get(): Promise<LicenseSeen> {
    return seenOut(await this.wire.unary("License", "Get", {}));
  }

  async remove(): Promise<LicenseSeen> {
    return seenOut(await this.wire.unary("License", "Remove", {}));
  }
}

function reportLicenseOut(wire: W | undefined): ReportLicense {
  const state: string | undefined = wire?.["state"];
  if (state !== undefined && (held as readonly string[]).includes(state)) {
    const one: W = wire?.[state] ?? {};
    return { state: state.replaceAll("_", "-") as "valid", id: one["id"] ?? "", licensee: one["licensee"] ?? "", features: features(one["features"]) };
  }
  return { state: state === "rejected" ? "rejected" : "none" };
}

function nodeSizeOut(wire: W): NodeSize {
  return {
    kind: word(wire["kind"], "node_kind") as NodeKind,
    ...(present(wire, "cpus") ? { cpus: Number(wire["cpus"]) } : {}),
    ...(present(wire, "memory") ? { memory: Number(wire["memory"]) } : {}),
  };
}

function reportOut(wire: W): UsageReport {
  return {
    format: wire["format"] ?? 0,
    cluster: wire["cluster"] ?? "",
    release: wire["release"] ?? "",
    commit: wire["commit"] ?? "",
    sent: time(wire["sent"]),
    license: reportLicenseOut(wire["license"]),
    nodes: (wire["nodes"] ?? []).map(nodeSizeOut),
    controls: wire["controls"] ?? 0,
    workers: wire["workers"] ?? 0,
    ingress: wire["ingress"] ?? 0,
    workerCpus: Number(wire["worker_cpus"] ?? 0),
    workerMemory: Number(wire["worker_memory"] ?? 0),
    machines: wire["machines"] ?? 0,
    machineCpus: Number(wire["machine_cpus"] ?? 0),
    machineMemory: Number(wire["machine_memory"] ?? 0),
    disks: wire["disks"] ?? 0,
    networks: wire["networks"] ?? 0,
    points: wire["points"] ?? 0,
  };
}

export function reportingOut(wire: W): Reporting {
  return {
    sent: wire["sent"] === true,
    because: word(wire["because"], "because") as Because,
    ...(present(wire, "last") ? { last: time(wire["last"]) } : {}),
    ...(present(wire, "next") ? { next: reportOut(wire["next"]) } : {}),
  };
}

export class UsageReports$ implements UsageReports {
  constructor(private readonly wire: Wire) {}

  async get(): Promise<Reporting> {
    return reportingOut(await this.wire.unary("UsageReports", "Get", {}));
  }
}
