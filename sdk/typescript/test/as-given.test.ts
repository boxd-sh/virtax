import { afterEach, beforeEach, expect, test } from "bun:test";
import { connect, GiB, type Client, type OciMachine } from "virtax";
import protobuf from "protobufjs";
import { asGiven } from "../src/internal/given.js";
import { Wire } from "../src/internal/wire.js";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control;
let client: Client;
let machine: OciMachine;

beforeEach(async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const network = await client.network.create({});
  machine = await client.machine.create({ cpus: 2, memory: GiB(2), from: await client.image.oci("docker.io/library/alpine:3"), devices: [client.machine.device.net({ network })] });
});

afterEach(async () => {
  await client.close();
  await cluster.close();
});

type Width = "u32" | "u64" | "span";
const bad: Record<Width, [value: unknown, written: string][]> = {
  u32: [[-1, "-1"], [1.5, "1.5"], [Number.NaN, "NaN"], [Number.POSITIVE_INFINITY, "Infinity"], [2 ** 32, "4294967296"], [2 ** 32 + 1, "4_294_967_297"], ["5", "type string ('5')"], [5n, "type bigint (5n)"]],
  u64: [[-1, "-1"], [1.5, "1.5"], [Number.NaN, "NaN"], [Number.POSITIVE_INFINITY, "Infinity"], [2 ** 64, "18_446_744_073_709_552_000"], ["5", "type string ('5')"], [2n ** 63n, "type bigint (9223372036854775808n)"], [Object.create(null), "[Object: null prototype] {}"], [Object.assign(Object.create(null), { a: 1 }), "[Object: null prototype]"], ["it's", `type string ("it's")`]],
  span: [[-1, "-1"], [0.5, "0.5"], [Number.NaN, "NaN"], [Number.NEGATIVE_INFINITY, "-Infinity"], [2 ** 63, "9_223_372_036_854_776_000"], ["5", "type string ('5')"]],
};
const most: Record<Width, string> = { u32: "4294967295", u64: "18446744073709551615", span: "9223372036854775807" };

type Row = [method: string, field: string, width: Width, call: (value: never) => Promise<unknown> | AsyncIterable<unknown>];

const rows = (): Row[] => {
  const m = machine.id;
  const net = machine.devices.find((device) => device.kind === "net")!.name;
  const image = { kind: "oci", disk: "dsk_none" } as never;
  return [
    ["Zone.Set", "ttl", "u64", (ttl) => client.zone.set("zon_none", { name: "a.example.com", kind: "a", values: ["192.0.2.1"], ttl })],
    ["Machine.Stop", "grace", "u64", (grace) => client.machine.stop(m, { grace })],
    ["Machine.Stop", "grace", "u64", (grace) => client.machine.restart(m, { grace })],
    ["Machine.Move", "held_still_at_most", "span", (heldStillAtMost) => client.machine.move(m, { heldStillAtMost })],
    ["Machine.Resize", "cpus", "u32", (cpus) => client.machine.resize(m, { cpus })],
    ["Machine.Resize", "memory", "u64", (memory) => client.machine.resize(m, { memory })],
    ["Machine.Create", "start.oci.size.cpus", "u32", (cpus) => client.machine.create({ cpus, memory: GiB(1), from: image, devices: [] })],
    ["Machine.Create", "start.oci.size.memory", "u64", (memory) => client.machine.create({ cpus: 1, memory, from: image, devices: [] })],
    ["Machine.Create", "start.oci.size.most.cpus", "u32", (cpus) => client.machine.create({ cpus: 1, memory: GiB(1), most: { cpus, memory: GiB(2) }, from: image, devices: [] })],
    ["Machine.Create", "start.oci.size.most.memory", "u64", (memory) => client.machine.create({ cpus: 1, memory: GiB(1), most: { cpus: 2, memory }, from: image, devices: [] })],
    ["Machine.Create", "start.oci.inside.environment.files[0].mode", "u32", (mode) => client.machine.create({ cpus: 1, memory: GiB(1), from: image, devices: [], files: [{ path: "/k", secret: { store: "sto_none", name: "k" }, mode }] })],
    ["Machine.Egress", "egress.rules.rules[0].ports[0].port", "u32", (port) => client.machine.setEgress(m, net, [{ action: "allow", to: "10.0.0.0/8", ports: [port] }])],
    ["Machine.Egress", "egress.rules.rules[0].ports[0].ports.to", "u32", (to) => client.machine.setEgress(m, net, [{ action: "allow", to: "10.0.0.0/8", ports: [{ from: 1, to }] }])],
    ["Disk.Create", "size", "u64", (size) => client.disk.create({ size })],
    ["Disk.Grow", "size", "u64", (size) => client.disk.grow("dsk_none", { size })],
    ["Port.Allocate", "port.port", "u32", (port) => client.port.allocate({ range: "public", protocol: "tcp", port })],
    ["Port.Allocate", "port.ports.from", "u32", (from) => client.port.allocate({ range: "public", protocol: "tcp", port: { from, to: 2 } })],
    ["Port.Allocate", "to.port", "u32", (port) => client.port.allocate({ range: "public", protocol: "tcp", to: { machine: m, net, port } })],
    ["Port.Point", "to.port", "u32", (port) => client.port.point("prt_none", { machine: m, net, port })],
    ["Gateway.Create", "port.ports.to", "u32", (to) => client.gateway.create({ range: "public", port: { from: 2000, to } })],
    ["Host.Create", "to.port", "u32", (port) => client.host.create({ hostname: "a.example.com", to: { machine: m, port } })],
    ["Host.Point", "to.port", "u32", (port) => client.host.point("hst_none", { machine: m, port })],
    ["Fs.Read", "length", "u64", (length) => client.machine.fs.read(m, "/etc/hostname", { length })],
    ["Fs.Read", "offset", "u64", (offset) => client.machine.fs.readStream(m, "/etc/hostname", { offset })],
    ["Fs.Mkdir", "mode", "u32", (mode) => client.machine.fs.mkdir(m, "/d", { mode })],
    ["Inside.Logs", "tail", "u32", (tail) => client.machine.logs(m, { tail })],
  ];
};

async function refusal(made: Promise<unknown> | AsyncIterable<unknown>): Promise<unknown> {
  try {
    if (Symbol.asyncIterator in made) for await (const _ of made as AsyncIterable<unknown>) break;
    else await made;
  } catch (error) {
    return error;
  }
  return undefined;
}

test("every number a request carries is refused before it is sent when its field cannot carry it as given, as Node refuses an argument", async () => {
  for (const [method, field, width, call] of rows()) {
    for (const [value, written] of bad[width]) {
      const before = cluster.server.calls.filter((one) => one.method === method).length;
      const error = (await refusal(call(value as never))) as Error & { code?: string };
      const said = `${method} ${field} ${written}`;
      expect([said, error?.constructor?.name]).toEqual([said, typeof value === "number" ? "RangeError" : "TypeError"]);
      expect([said, error.code]).toEqual([said, typeof value === "number" ? "ERR_OUT_OF_RANGE" : "ERR_INVALID_ARG_TYPE"]);
      const must = Number.isInteger(value) ? `It must be >= 0 && <= ${most[width]}` : "It must be an integer";
      expect([said, error.message]).toEqual([said, typeof value === "number" ? `The value of "${field}" is out of range. ${must}. Received ${written}` : `The "${field}" argument must be of type number. Received ${written}`]);
      expect([said, cluster.server.calls.filter((one) => one.method === method).length]).toEqual([said, before]);
    }
  }
});

test("adding to what a machine has is refused when the total is not whole or is more than the field holds", async () => {
  const before = cluster.server.calls.filter((one) => one.method === "Machine.Resize").length;
  expect(((await refusal(client.machine.addCpu(machine.id, 0.5))) as Error).message).toBe(`The value of "cpus" is out of range. It must be an integer. Received 2.5`);
  expect(((await refusal(client.machine.addCpu(machine.id, 2 ** 32))) as Error).message).toBe(`The value of "cpus" is out of range. It must be >= 0 && <= 4294967295. Received 4_294_967_298`);
  expect(((await refusal(client.machine.addMemory(machine.id, 2 ** 64))) as Error).constructor.name).toBe("RangeError");
  expect(cluster.server.calls.filter((one) => one.method === "Machine.Resize").length).toBe(before);
});

test("removing more processors or memory than a machine has is refused as below nothing, before the resize is sent", async () => {
  const before = cluster.server.calls.filter((one) => one.method === "Machine.Resize").length;
  expect(((await refusal(client.machine.removeCpu(machine.id, 3))) as Error).message).toBe(`The value of "cpus" is out of range. It must be >= 0 && <= 4294967295. Received -1`);
  expect(((await refusal(client.machine.removeMemory(machine.id, GiB(3)))) as Error).message).toBe(`The value of "memory" is out of range. It must be >= 0 && <= 18446744073709551615. Received ${-GiB(1)}`);
  expect(cluster.server.calls.filter((one) => one.method === "Machine.Resize").length).toBe(before);
});

test("the numbers carried in a stream are refused before they are written: an exec's timeout, a terminal's size, a tunnel's port, a file's mode", async () => {
  const calls: [string, () => Promise<unknown>][] = [
    ["timeout", () => client.machine.exec(machine.id, ["true"], { timeout: 1.5 })],
    ["columns", () => client.machine.connect(machine.id, { terminal: { columns: -1, rows: 24 } })],
    ["port", () => client.machine.tunnel(machine.id, 70000.5)],
    ["mode", () => client.machine.fs.write(machine.id, "/f", "x", { mode: -1 })],
  ];
  const opened = () => cluster.server.calls.filter((one) => ["Inside.Exec", "Inside.Tunnel", "Fs.Write"].includes(one.method)).length;
  const before = opened();
  for (const [field, call] of calls) {
    const error = (await refusal(call())) as Error;
    expect([field, error?.constructor?.name, error?.message]).toMatchObject([field, "RangeError", expect.stringContaining(`${field}" is out of range`)]);
  }
  await client.machine.get(machine.id);
  expect(opened()).toBe(before);
});

test("a number its field carries as given goes out unchanged", async () => {
  await client.zone.create({ domain: "apps.example.com" }).then((zone) => client.zone.set(zone, { name: "a.apps.example.com", kind: "a", values: ["192.0.2.1"], ttl: 2 ** 40 }));
  const set = cluster.server.calls.find((one) => one.method === "Zone.Set")!.request as { ttl: number };
  expect(Number(set.ttl)).toBe(2 ** 40);
  await client.disk.create({ size: 2 ** 60 });
  const made = cluster.server.calls.find((one) => one.method === "Disk.Create")!.request as { size: number };
  expect(Number(made.size)).toBe(2 ** 60);
});

test("following the events refuses a point to follow from that is not one, before the stream is opened", async () => {
  const wire = new Wire("api.virtax.example", "key-1");
  await wire.open();
  try {
    const before = cluster.server.calls.filter((one) => one.method === "Cluster.Events").length;
    const error = (await wire.follow("Cluster", "Events", { after: -1, follow: true }).catch((caught: unknown) => caught)) as Error;
    expect([error.constructor.name, error.message]).toEqual(["RangeError", `The value of "after" is out of range. It must be >= 0 && <= 18446744073709551615. Received -1`]);
    expect(cluster.server.calls.filter((one) => one.method === "Cluster.Events").length).toBe(before);
  } finally {
    wire.close();
  }
});

test("a number in a map is judged as any other, named by its key", () => {
  const root = protobuf.Root.fromJSON({
    nested: {
      t: {
        nested: {
          Counted: { fields: { counts: { keyType: "string", type: "uint32", id: 1 } as protobuf.IField } },
          Answer: { fields: {} },
          T: { methods: { Do: { requestType: "Counted", responseType: "Answer" } } },
        },
      },
    },
  });
  root.resolveAll();
  expect(() => asGiven(root, "/t.T/Do", { counts: { a: 1, b: 7 } })).not.toThrow();
  expect(() => asGiven(root, "/t.T/Do", { counts: { a: 1, b: -1 } })).toThrow(`The value of "counts["b"]" is out of range. It must be >= 0 && <= 4294967295. Received -1`);
});

test("null where a number must be given is refused before anything is sent; where a number may be left out, null leaves it out", async () => {
  const allocations = () => cluster.server.calls.filter((one) => one.method === "Port.Allocate").length;
  const before = allocations();
  const error = (await refusal(client.port.allocate({ range: "public", protocol: "tcp", port: null as never }))) as Error;
  expect([error.constructor.name, error.message]).toEqual(["TypeError", `The "port" argument must be of type number. Received null`]);
  expect(allocations()).toBe(before);
  await client.machine.move(machine.id, { heldStillAtMost: null as never }).catch(() => undefined);
  const moved = cluster.server.calls.filter((one) => one.method === "Machine.Move").at(-1)!.request as Record<string, unknown>;
  expect(moved["held_still_at_most"] ?? undefined).toBeUndefined();
});

test("a duplex whose answers were read before its first message is refused is cancelled there, not left open", async () => {
  await client.close();
  await cluster.close();
  let cancelled = () => {};
  const ended = new Promise<"cancelled">((resolve) => {
    cancelled = () => resolve("cancelled");
  });
  cluster = await control({
    handlers: {
      "Inside.Exec": (call: { on(event: string, listener: () => void): void }) =>
        new Promise<void>((resolve) => {
          call.on("cancelled", () => {
            cancelled();
            resolve();
          });
        }),
    },
  });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const wire = new Wire("api.virtax.example", "key-1");
  await wire.open();
  try {
    const call = wire.duplex("Inside", "Exec");
    void (async () => {
      for await (const _ of call.answers);
    })().catch(() => undefined);
    for (let tries = 0; tries < 200 && !cluster.server.calls.some((one) => one.method === "Inside.Exec"); tries += 1) await new Promise((later) => setTimeout(later, 10));
    expect(cluster.server.calls.some((one) => one.method === "Inside.Exec")).toBe(true);
    const error = (await call.send({ start: { machine: "mch_x", exec: { command: ["sh"], terminal: { columns: -1, rows: 24 } } } }).catch((caught: unknown) => caught)) as Error;
    expect([error.constructor.name, error.message]).toEqual(["RangeError", `The value of "start.exec.terminal.columns" is out of range. It must be >= 0 && <= 4294967295. Received -1`]);
    expect(await Promise.race([ended, new Promise((later) => setTimeout(() => later("still open"), 2_000))])).toBe("cancelled");
  } finally {
    wire.close();
  }
});

test("a client that is closed ends the streams it still has open: a command left running is cancelled at the fake", async () => {
  await client.close();
  await cluster.close();
  let cancelled = () => {};
  const ended = new Promise<"cancelled">((resolve) => {
    cancelled = () => resolve("cancelled");
  });
  cluster = await control({
    handlers: {
      "Inside.Exec": (call: { on(event: string, listener: () => void): void; sendMetadata(metadata: unknown): void }) =>
        new Promise<void>((resolve) => {
          call.on("cancelled", () => {
            cancelled();
            resolve();
          });
        }),
    },
  });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  void client.machine.spawn("mch_x" as never, ["sleep", "60"]).catch(() => undefined);
  for (let tries = 0; tries < 200 && !cluster.server.calls.some((one) => one.method === "Inside.Exec"); tries += 1) await new Promise((later) => setTimeout(later, 10));
  expect(cluster.server.calls.some((one) => one.method === "Inside.Exec")).toBe(true);
  await client.close();
  expect(await Promise.race([ended, new Promise((later) => setTimeout(() => later("still open"), 2_000))])).toBe("cancelled");
});
