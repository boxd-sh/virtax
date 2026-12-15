import { afterEach, expect, test } from "bun:test";
import { connect, failed, type Client } from "virtax";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control | undefined;
let client: Client | undefined;

afterEach(async () => {
  await client?.close();
  await cluster?.close();
});

async function start(): Promise<Client> {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  return client;
}

test("a move sends its span in milliseconds, and a span of nothing is refused with its field", async () => {
  const client = await start();
  const network = await client.network.create({});
  const machine = await client.machine.create({
    cpus: 1,
    memory: 1024 ** 3,
    from: await client.image.oci("docker.io/library/alpine:3"),
    devices: [client.machine.device.net({ network })],
  });
  await client.machine.move(machine, { to: "worker-2", heldStillAtMost: 50 });
  const moves = cluster!.server.calls.filter((call) => call.method === "Machine.Move");
  expect(Number((moves[0]?.request as Record<string, unknown>)["held_still_at_most"])).toBe(50);

  const refused = await client.machine.move(machine, { heldStillAtMost: 0 }).catch((error: unknown) => error);
  expect(failed(refused, "invalid")).toBe(true);
  if (failed(refused, "invalid")) expect(refused.failure).toMatchObject({ code: "not-a-span", heldStillAtMost: 0 });
});

test("a network made with a range says it, and a range that overlaps another is taken", async () => {
  const client = await start();
  const own = await client.network.create({ range: "10.70.4.0/24", name: "own" });
  expect(own.range).toBe("10.70.4.0/24");
  expect((await client.network.get(own.id)).range).toBe("10.70.4.0/24");
  expect((await client.network.create({})).range).toBeUndefined();

  const taken = await client.network.create({ range: "10.70.4.128/25" }).catch((error: unknown) => error);
  expect(failed(taken, "conflict")).toBe(true);
  if (failed(taken, "conflict")) expect(taken.failure).toMatchObject({ code: "range-taken", range: "10.70.4.128/25", network: own.id });
});

test("a host that wakes its machine says so", async () => {
  const client = await start();
  const network = await client.network.create({});
  const machine = await client.machine.create({
    cpus: 1,
    memory: 1024 ** 3,
    from: await client.image.oci("docker.io/library/alpine:3"),
    devices: [client.machine.device.net({ network })],
  });
  const waking = await client.host.create({ hostname: "www.example.org", to: { machine, port: 80 }, wakes: true });
  expect(waking.wakes).toBe(true);
  const plain = await client.host.create({ hostname: "api.example.org", to: { machine, port: 80 } });
  expect(plain.wakes).toBe(false);
  const asked = cluster!.server.calls.filter((call) => call.method === "Host.Create");
  expect((asked[0]?.request as Record<string, unknown>)["wakes"]).toBe(true);
});
