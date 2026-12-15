import { afterEach, expect, test } from "bun:test";
import { connect, type Client } from "virtax";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control | undefined;
let client: Client | undefined;

afterEach(async () => {
  await client?.close();
  await cluster?.close();
});

test("a disk that is not ready says what it waits for, and a ready one says nothing", async () => {
  cluster = await control({
    handlers: {
      "Disk.Get": ({ request }) =>
        request["disk"] === "dsk_waits"
          ? { id: "dsk_waits", size: 1024 ** 3, ready: false, waiting: "the pool has no room for its layer" }
          : { id: request["disk"], size: 1024 ** 3, ready: true, waiting: null },
    },
  });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  expect(await client.disk.get("dsk_waits")).toMatchObject({ ready: false, waiting: "the pool has no room for its layer" });
  expect((await client.disk.get("dsk_ready")).waiting).toBeUndefined();
});

test("a machine shows the last move or hibernation of it that was called off, and nothing when there is none", async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const network = await client.network.create({});
  const machine = await client.machine.create({ cpus: 1, memory: 1024 ** 3, from: await client.image.oci("docker.io/library/alpine:3"), devices: [client.machine.device.net({ network })] });
  expect((await client.machine.get(machine.id)).calledOff).toBeUndefined();
  cluster.state.machines.get(machine.id)["called_off"] = { doing: "DOING_HIBERNATION", why: "the pool has no room for its memory", at: { seconds: 1_798_761_600, nanos: 0 } };
  expect((await client.machine.get(machine.id)).calledOff).toEqual({ doing: "hibernation", why: "the pool has no room for its memory", at: new Date(1_798_761_600_000) });
});

async function noStreamLeft(): Promise<number> {
  for (let i = 0; i < 100 && cluster!.state.listeners.size > 0; i++) await new Promise((resolve) => setTimeout(resolve, 2));
  return cluster!.state.listeners.size;
}

test("a restart and a move are followed as they happen, and leave no stream open", async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const network = await client.network.create({});
  const machine = await client.machine.create({ cpus: 1, memory: 1024 ** 3, from: await client.image.oci("docker.io/library/alpine:3"), devices: [client.machine.device.net({ network })] });
  let at = Date.now();
  expect(await client.machine.restart(machine)).toEqual({ machine: machine.id, wanted: "running" });
  expect(Date.now() - at).toBeLessThan(200);
  expect(await noStreamLeft()).toBe(0);
  cluster.state.machines.get(machine.id)["moving"] = "worker-2";
  at = Date.now();
  const steps: string[] = [];
  for await (const progress of client.machine.moving(machine)) steps.push(progress.step);
  expect(steps).toEqual(["preparing", "copying-memory", "copying-memory", "switching-over", "done"]);
  expect(Date.now() - at).toBeLessThan(200);
  expect(await noStreamLeft()).toBe(0);
});

test("a point that can never become ready says why, and waiting for it ends with point-failed", async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const network = await client.network.create({});
  const machine = await client.machine.create({ cpus: 1, memory: 1024 ** 3, from: await client.image.oci("docker.io/library/alpine:3"), devices: [client.machine.device.net({ network })] });
  const point = await client.machine.capture(machine);
  const why = "its machine stopped before all of the point was kept";
  Object.assign(cluster.state.points.get(point.id), { ready: false, failed: why });
  expect((await client.point.get(point.id)).failed).toBe(why);
  const error = await client.waitForReady(point).then(() => undefined, (caught: unknown) => caught);
  expect((error as { failure: unknown }).failure).toEqual({ class: "conflict", code: "point-failed", point: point.id, why, message: "the point could not be kept, and never becomes ready" });
  expect((await client.point.get(point.id)).failed).toBe(why);
  const fine = await client.machine.capture(machine);
  expect((await client.waitForReady(fine)).failed).toBeUndefined();
});
