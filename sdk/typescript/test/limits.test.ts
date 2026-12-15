import { afterEach, beforeEach, expect, test } from "bun:test";
import { connect, GiB, VirtaxError, type Client, type OciMachine } from "virtax";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control;
let client: Client;
let machine: OciMachine;

const KEY = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIItzvmlY9NWBDhOylN/2CYJ2xtsX/BAlFi7eLQaXgMzf";
const long = "n".repeat(129);
const blocks = Array.from({ length: 17 }, (_, at) => `192.0.2.${at}`);

beforeEach(async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const network = await client.network.create({});
  machine = await client.machine.create({ cpus: 1, memory: GiB(1), from: await client.image.oci("docker.io/library/alpine:3"), devices: [client.machine.device.net({ network })] });
});

afterEach(async () => {
  await client.close();
  await cluster.close();
});

async function what(call: Promise<unknown>): Promise<string | undefined> {
  const caught = await call.then(
    () => undefined,
    (error: unknown) => error,
  );
  if (!(caught instanceof VirtaxError)) return `answered: ${String(caught)}`;
  const failure = caught.failure;
  return failure.code === "over-limit" && "what" in failure ? failure.what : failure.code;
}

test("every operation of the fake that takes a name or blocks of addresses refuses what is over the limit, as control does", async () => {
  const net = machine.devices.find((device) => device.kind === "net")!.name;
  const network = await client.network.create({ name: "ok" });
  const disk = await client.disk.create({ size: GiB(1) });
  const point = await client.machine.capture(machine, { name: "ok" });
  const port = await client.port.allocate({ range: "public", protocol: "tcp" });
  const gateway = await client.gateway.create({ range: "public" });
  const zone = await client.zone.create({ domain: "limits.example" });
  const host = await client.host.create({ hostname: "h.limits.example", to: { machine, port: 80 } });
  const certificate = await client.certificate.issue({ hostnames: ["c.limits.example"], issuer: "internal" });
  const fixture = (name: string) => readFileSync(join(import.meta.dir, `../../../control/bin/tests/fixtures/${name}.pem`), "utf8");
  const store = await client.secret.createStore({ secrets: { password: "p", certificate: fixture("certificate"), key: fixture("key") } });
  const credential = await client.registryCredential.create({ registry: "registry.example.com" as never, username: "u", password: "p" });
  const rows: [string, () => Promise<unknown>, string][] = [
    ["network.create", () => client.network.create({ name: long }), "name"],
    ["network.update", () => client.network.update(network, { name: long }), "name"],
    ["disk.create", () => client.disk.create({ size: GiB(1), name: long }), "name"],
    ["disk.update", () => client.disk.update(disk, { name: long }), "name"],
    ["machine.update", () => client.machine.update(machine, { name: long }), "name"],
    ["machine.capture", () => client.machine.capture(machine, { name: long }), "name"],
    ["point.update", () => client.point.update(point, { name: long }), "name"],
    ["port.allocate", () => client.port.allocate({ range: "public", protocol: "tcp", name: long }), "name"],
    ["port.allocate from", () => client.port.allocate({ range: "public", protocol: "tcp", from: blocks }), "from"],
    ["port.update", () => client.port.update(port, { name: long }), "name"],
    ["port.allow", () => client.port.allow(port, blocks), "from"],
    ["gateway.create", () => client.gateway.create({ range: "public", name: long }), "name"],
    ["gateway.create from", () => client.gateway.create({ range: "public", from: blocks }), "from"],
    ["gateway.create keys", () => client.gateway.create({ range: "public", keys: [{ key: KEY, name: long }] }), "name"],
    ["gateway.update", () => client.gateway.update(gateway, { name: long }), "name"],
    ["gateway.allow", () => client.gateway.allow(gateway, blocks), "from"],
    ["gateway.authorize", () => client.gateway.authorize(gateway, KEY, { name: long }), "name"],
    ["zone.create", () => client.zone.create({ domain: "other.example", name: long }), "name"],
    ["zone.update", () => client.zone.update(zone, { name: long }), "name"],
    ["host.create", () => client.host.create({ hostname: "g.limits.example", to: { machine, port: 80 }, name: long }), "name"],
    ["host.create from", () => client.host.create({ hostname: "g.limits.example", to: { machine, port: 80 }, from: blocks }), "from"],
    ["host.update", () => client.host.update(host, { name: long }), "name"],
    ["host.allow", () => client.host.allow(host, blocks), "from"],
    ["certificate.issue", () => client.certificate.issue({ hostnames: ["d.limits.example"], issuer: "internal", name: long }), "name"],
    ["certificate.update", () => client.certificate.update(certificate, { name: long }), "name"],
    ["certificate.given", () => client.certificate.given({ certificate: { store: store.id, name: "certificate" }, key: { store: store.id, name: "key" }, name: long }), "name"],
    ["secret.createStore", () => client.secret.createStore({ name: long }), "name"],
    ["secret.updateStore", () => client.secret.updateStore(store, { name: long }), "name"],
    ["registryCredential.create", () => client.registryCredential.create({ registry: "registry.example.com" as never, username: "u", password: "p", name: long }), "name"],
    ["registryCredential.update", () => client.registryCredential.update(credential, { name: long }), "name"],
    ["network.create labels", () => client.network.create({ labels: Object.fromEntries(Array.from({ length: 65 }, (_, at) => [`k${at}`, "v"])) }), "labels"],
    ["network.create tag", () => client.network.create({ tags: ["t".repeat(64)] }), "tag"],
  ];
  const answers: [string, string | undefined][] = [];
  for (const [operation, call] of rows) answers.push([operation, await what(call())]);
  expect(answers).toEqual(rows.map(([operation, , expected]) => [operation, expected]));
  expect(net).toBeDefined();
});

test("the limits are judged where control judges them: after what is not given and the door's lookups, before the apply's", async () => {
  expect(await what(client.port.allocate({ range: "nowhere", protocol: "tcp", name: long }))).toBe("no-such-range");
  expect(await what(client.port.allocate({ range: "nowhere", protocol: "tcp", from: blocks }))).toBe("from");
  expect(await what(client.port.allocate({ range: "public", protocol: "tcp", name: long, to: { machine: "mch_none", net: "main", port: 80 } }))).toBe("name");
  expect(await what(client.gateway.create({ range: "nowhere", from: blocks }))).toBe("from");
  expect(await what(client.gateway.create({ range: "public", name: long, to: "mch_none" }))).toBe("name");
  expect(await what(client.gateway.allow("gtw_none", blocks))).toBe("from");
  expect(await what(client.host.allow("hst_none", blocks))).toBe("from");
  expect(await what(client.port.allow("prt_none", blocks))).toBe("from");
  expect(await what(client.network.update("net_none", { name: long }))).toBe("no-such-network");
  await client.host.create({ hostname: "taken.limits.example", to: { machine, port: 80 } });
  expect(await what(client.host.create({ hostname: "taken.limits.example", to: { machine, port: 80 }, name: long }))).toBe("name");
});

test("a net's names and rules are judged at the door, as control judges them: on create, on plug and on setting the names, before the machine is looked up", async () => {
  const network = await client.network.create({});
  const names = (count: number) => Array.from({ length: count }, (_, at) => `n${at}.internal`);
  const rules = (count: number) => Array.from({ length: count }, (_, at) => ({ action: "allow" as const, to: "10.0.0.0/8", ports: [1000 + at] }));
  const image = await client.image.oci("docker.io/library/alpine:3");
  const create = (net: { names?: string[]; egress?: ReturnType<typeof rules> }) =>
    client.machine.create({ cpus: 1, memory: GiB(1), from: image, devices: [client.machine.device.net({ network, ...net })], name: long });
  expect(await what(create({ names: names(17) }))).toBe("names");
  expect(await what(create({ egress: rules(33), names: names(17) }))).toBe("rules");
  expect(await what(create({ names: names(16) }))).toBe("name");
  expect(await what(client.machine.addDevice(machine, client.machine.device.net({ network, name: "eth9", names: names(17) })))).toBe("names");
  expect(await what(client.machine.addDevice("mch_none", client.machine.device.net({ network, name: "eth9", names: names(17) })))).toBe("names");
  expect(await what(client.machine.addDevice("mch_none", client.machine.device.net({ network, name: "eth9", egress: rules(33) })))).toBe("rules");
  const net = machine.devices.find((device) => device.kind === "net")!.name;
  expect(await what(client.machine.setNames(machine, net, names(17)))).toBe("names");
  expect(await what(client.machine.setNames("mch_none", net, names(17)))).toBe("names");
  expect(await what(client.machine.setNames("mch_none", net, names(16)))).toBe("no-such-machine");
  const set = await client.machine.setNames(machine, net, names(16));
  expect(set.devices.find((device) => device.kind === "net" && device.name === net)).toMatchObject({ names: names(16) });
  const plugged = await client.machine.addDevice(machine, client.machine.device.net({ network, name: "eth9", names: names(16), egress: rules(32) }));
  expect(plugged.devices.find((device) => device.kind === "net" && device.name === "eth9")).toMatchObject({ names: names(16) });
});

test("a name of exactly the most a name may be is taken, and one more is over the limit", async () => {
  const most = "n".repeat(128);
  expect((await client.network.create({ name: most })).name).toBe(most);
  expect(await what(client.network.create({ name: `${most}n` }))).toBe("name");
});
