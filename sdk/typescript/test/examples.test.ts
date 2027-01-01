import { afterEach, beforeEach, expect, test } from "bun:test";
import { connect, failed, GiB, VirtaxError, type Client, type DiskId, type Egress, type Machine, type NetState, type Network, type OciMachine, type OciPoint } from "virtax";
import type { Control } from "../src/testing/control.js";
import { phasesTakingTime } from "./phases-take-time.js";
import { program, tool } from "../examples/access.js";
import { windows } from "../examples/efi.js";
import { bootACopy, fork, forkAll } from "../examples/fork.js";
import { agent, withMetrics } from "../examples/guest-service.js";
import { sleepAndWake } from "../examples/hibernate.js";
import { metadataService, whoIsCalling } from "../examples/host-service.js";
import { byId } from "../examples/ids.js";
import { certificates, customDomain, cutOver, onlyTheOffice, ports, ranges, website } from "../examples/ingress.js";
import { lookInside } from "../examples/inside.js";
import { operate } from "../examples/operate.js";
import { rollback } from "../examples/rollback.js";
import { bake, fromTemplate, makeTemplate } from "../examples/template.js";

let cluster: Control;
let client: Client;
let network: Network;
const fixtures = `${import.meta.dir}/../../../control/bin/tests/fixtures`;

beforeEach(async () => {
  cluster = await phasesTakingTime(30);
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  network = await client.network.create({ name: "examples" });
});

afterEach(async () => {
  await client.close();
  await cluster.close();
});

function quietly<T>(run: () => Promise<T>): Promise<T> {
  const log = console.log;
  console.log = () => {};
  return run().finally(() => {
    console.log = log;
  });
}

async function code(promise: Promise<unknown>): Promise<string> {
  const error = await promise.then(
    () => undefined,
    (caught: unknown) => caught,
  );
  expect(error).toBeInstanceOf(VirtaxError);
  return (error as VirtaxError).failure.code;
}

/** A machine that runs, as each example that takes one is given it: made, and waited for until it runs. */
async function aMachine(withData = false, egress?: Egress): Promise<OciMachine> {
  const made = await client.machine.create(
    {
    name: "web",
    labels: { app: "web" },
    tags: ["demo"],
    cpus: 2,
    memory: GiB(2),
    most: { cpus: 8, memory: GiB(16) },
    from: await client.image.oci("docker.io/library/nginx:1.29"),
    devices: [
      client.machine.device.net({ name: "main", network, ...(egress !== undefined ? { egress } : {}) }),
      ...(withData ? [client.machine.device.block({ name: "data", disk: await client.disk.create({ size: GiB(1) }), mountAt: "/data" })] : []),
    ],
    },
    { wait: true },
  );
  if (!("arrived" in made)) throw new Error("the test's machine did not start");
  return made.arrived as OciMachine;
}

test("fresh-machine: a network, a disk, secrets and two machines from images", async () => {
  await import("../examples/fresh-machine.js");
  const { simple, machine } = await import("../examples/fresh-machine.js");
  expect(simple.kind).toBe("oci");
  expect(simple.command).toEqual(["/usr/bin/nginx"]);
  expect(machine.command).toEqual(["/app/server"]);
  expect(machine.args).toEqual(["--port", "8080"]);
  expect(machine.services).toEqual([{ service: "metrics", config: { interval: "10s", labels: { tier: "api" } } }]);
  expect(machine.env["PAYMENTS_KEY"]).toMatchObject({ name: "STRIPE_KEY" });
  const inner = machine.devices.find((device) => device.name === "inner");
  expect(inner).toMatchObject({ kind: "net", ip: "10.232.4.98", mac: "02:00:0a:e8:04:62", egress: false });
  expect(machine.devices.find((device) => device.name === "boot")).toMatchObject({ kind: "block", boot: true });
  const data = machine.devices.find((device) => device.name === "data");
  expect(data).toMatchObject({ kind: "block", mountAt: "/data" });
  expect((await client.disk.get((data as { disk: DiskId }).disk)).size).toBe(GiB(100));
});

test("access: a program with a key, and a tool that pairs and makes a key", async () => {
  await quietly(program);
  await quietly(tool);
  expect(cluster.state.keys.size).toBe(0);
});

test("efi: a machine from a raw disk, reached by its console; exec is refused", async () => {
  expect(await code(windows(client, network))).toBe("over-most");
  const [machine] = await client.machine.list({ kind: "efi" });
  expect(machine).toMatchObject({ kind: "efi", name: "windows server", cpus: 4, memory: GiB(16) });
  expect(await code(client.machine.exec(machine!.id, ["whoami"]))).toBe("no-init-inside");
});

test("fork: a point, a fork from it, every device copied, and a cold copy", async () => {
  const source = await aMachine();
  const forked = await fork(client, source, network);
  expect(forked).toMatchObject({ kind: "oci", name: "fork of web", labels: { app: "web" }, phase: "running" });
  expect(await code(fork(client, await aMachine(true), network))).toBe("devices-do-not-line-up");
  const all = await forkAll(client, await aMachine(true), network);
  expect(all.devices.map((device) => device.name).sort()).toEqual(["boot", "data", "main"]);
  const cold = await bootACopy(client, source, network);
  expect(cold).toMatchObject({ cpus: 2, memory: GiB(2), name: "cold copy of web" });
});

test("guest-service: attach, configure and call a guest service", async () => {
  const machine = await aMachine();
  await quietly(() => withMetrics(client, machine));
  expect((await client.machine.get(machine.id)) as OciMachine).toMatchObject({ services: [{ service: "metrics", config: { interval: "1s" } }] });
  await quietly(() => agent.init({ config: {}, machine: machine.id, why: "started" }));
});

test("hibernate: hibernate, capture asleep, and wake", async () => {
  const machine = await aMachine();
  const woken = await sleepAndWake(client, machine);
  expect(woken).toMatchObject({ phase: "running", on: "worker-2" });
  expect(await client.point.list({ of: machine.id })).toHaveLength(1);
});

test("host-service: read the configuration; the runtime on a worker is not in the API", async () => {
  await quietly(() => metadataService(client));
  expect(await client.hostService.get("metadata")).toMatchObject({ address: "169.254.169.254", config: { region: "eu" }, env: { MODE: "strict" } });
  expect(await code(whoIsCalling("10.232.0.2"))).toBe("not-a-host-service");
});

test("ids: ids of what it made and a checked string; a disk's id where a machine's is wanted finds no machine", async () => {
  expect(await byId(client, network)).toBe("no-such-machine");
  const [machine] = await client.machine.list({ name: "kept by id" });
  expect(machine?.phase).toBe("hibernated");
  expect(await client.disk.list({ name: "kept by id" })).toHaveLength(1);
  expect((await client.node.list({ kind: "worker" })).every((node) => node.membership === "serving")).toBe(true);
});

test("ingress: ranges, the four ways to a public port, cutting over, a custom domain, certificates", async () => {
  const machine = await aMachine();
  const { ports: range } = await ranges(client);
  const got = await ports(client, machine, range);
  expect(got[0]).toBe("198.51.100.7:5432");
  expect(got[1]).toMatch(/^198\.51\.100\.\d:5432$/);
  expect(got[1]).not.toBe(got[0]);
  expect(got[2]).toMatch(/^198\.51\.100\.7:30\d\d\d$/);
  const [port] = await client.port.list({ machine: machine.id });
  const forked = await fork(client, machine, network);
  await cutOver(client, port!, forked);
  await onlyTheOffice(client, port!);
  expect(await client.port.get(port!.id)).toMatchObject({ to: { machine: forked.id, net: "main", port: 5432 }, from: ["192.0.2.0/24"] });
  expect((await client.port.list({ machine: forked.id })).map((one) => one.id)).toEqual([port!.id]);
  await quietly(() => customDomain(client, machine));
  expect(await client.host.list({ machine: machine.id })).toHaveLength(2);
  await quietly(() => website(client, machine, "www.example.org", { issuer: "letsencrypt-http" }));
  const made = await quietly(() => certificates(client, { certificate: `${fixtures}/certificate.pem`, key: `${fixtures}/key.pem` }));
  expect(made.map((certificate) => certificate.state)).toEqual(["issued", "issued", "issued"]);
});

test("inside: addresses, a command, a shell, a tunnel, files, logs, a variable and the console", async () => {
  const machine = await aMachine();
  await quietly(() => lookInside(client, machine));
  expect(new TextDecoder().decode(await client.machine.fs.read(machine, "/tmp/hello"))).toBe("hello\n");
  expect((await client.machine.get(machine.id)) as OciMachine).toMatchObject({ env: { LOG_LEVEL: "debug" } });
  const { code: exit, output } = await client.machine.exec(machine, ["uname", "-a"]);
  expect([exit, new TextDecoder().decode(output)]).toEqual([0, "Linux fake 6.18.0 x86_64 GNU/Linux\n"]);
});

test("operate: on a machine of its own, grown, given a disk and moved, and its worker drained and serving again", async () => {
  const other = await aMachine();
  const operated = await quietly(() => operate(client, "worker-1", network));
  expect(operated).toMatchObject({ name: "operated", cpus: 5, memory: GiB(9), on: "worker-2" });
  expect(await client.machine.get(other.id)).toMatchObject({ cpus: other.cpus, memory: other.memory });
  expect(await client.disk.list({ name: "scratch" })).toEqual([]);
  expect((await client.node.get("worker-1")).membership).toBe("serving");
  const what: string[] = [];
  for await (const event of client.events.watch({ after: 0 })) {
    what.push(event.what);
    if (event.what === "node-membership" && what.includes("machine-moved")) break;
  }
  expect(what).toContain("machine-moved");
  expect(what).not.toContain("node-left");
});

test("operate: a worker leaves only when told to", async () => {
  await quietly(() => operate(client, "worker-1", network, { leave: true }));
  expect((await client.node.list({ kind: "worker" })).map((node) => node.name)).not.toContain("worker-1");
});

test("rollback: a new machine from an older point, described as the old one", async () => {
  const machine = await aMachine();
  const point = (await client.machine.capture(machine)) as OciPoint;
  const back = await rollback(client, machine, point);
  expect(back).toMatchObject({ name: "web", labels: { app: "web" }, tags: ["demo"], phase: "running" });
  expect(back.id).not.toBe(machine.id);
  expect(await code(client.machine.get(machine.id))).toBe("no-such-machine");
});

test("template: boot once, capture, start warm copies; bake a root", async () => {
  const template = await makeTemplate(client, "docker.io/library/redis:8", network);
  expect(template).toMatchObject({ kind: "oci", name: "template of docker.io/library/redis:8", ready: true });
  const warm = await fromTemplate(client, template, "warm", network);
  expect(warm).toMatchObject({ name: "warm", command: ["/usr/bin/redis"] });
  expect((await bake(client, warm, network)).name).toBe("from the baked root");
});

test("a failure from the API is the sketch's failure", async () => {
  const machine = await aMachine();
  const error = await client.machine.remove(machine).catch((caught: unknown) => caught);
  expect(failed(error, "conflict")).toBe(true);
  expect((error as VirtaxError).failure).toEqual({ class: "conflict", code: "wrong-phase", phase: "running", message: "the machine cannot do this in the phase it is in" });
});

function mainNet(machine: Machine): NetState {
  const net = machine.devices.find((device): device is NetState => device.kind === "net" && device.name === "main");
  expect(net).toBeDefined();
  return net!;
}

test("rollback and fork: a machine made from a point is given the egress its source's net had", async () => {
  const rules: Egress = [{ action: "allow", to: "10.0.0.0/8", protocol: "tcp", ports: [443] }];
  for (const egress of [false, rules]) {
    const current = await aMachine(false, egress);
    const point = (await client.machine.capture(current)) as OciPoint;
    expect(mainNet(await rollback(client, current, point)).egress).toEqual(egress);
    expect(mainNet(await forkAll(client, await aMachine(true, egress), network)).egress).toEqual(egress);
    expect(mainNet(await fork(client, await aMachine(false, egress), network)).egress).toEqual(egress);
  }
});
