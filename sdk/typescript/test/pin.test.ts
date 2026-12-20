import { afterEach, expect, test } from "bun:test";
import { connect, VirtaxError, type Client, type Failure } from "virtax";
import { control, type Control } from "../src/testing/control.js";
import { Failed } from "../src/testing/fake.js";

let cluster: Control | undefined;
let client: Client | undefined;

afterEach(async () => {
  await client?.close();
  await cluster?.close();
  client = undefined;
  cluster = undefined;
});

test("a pinned disk says how far the cluster has got, and an unpinned one says nothing", async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const disk = await client.disk.create({ size: 1024 ** 3 }, { wait: true });
  expect(disk.pinned).toBeUndefined();
  expect((await client.disk.pin(disk)).pinned).toEqual({ on: ["worker-1", "worker-2"], workers: 2 });
  expect((await client.disk.get(disk.id)).pinned).toEqual({ on: ["worker-1", "worker-2"], workers: 2 });
  expect((await client.disk.unpin(disk.id)).pinned).toBeUndefined();
  expect((await client.disk.get(disk.id)).pinned).toBeUndefined();
});

test("a disk from an image is pinned on the workers of its architecture, and none yet when the cluster has none", async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const x86 = await client.disk.fromImage("docker.io/library/alpine:3", {}, { wait: true });
  expect((await client.disk.pin(x86)).pinned).toEqual({ on: ["worker-1", "worker-2"], workers: 2 });
  const arm = await client.disk.fromImage("docker.io/library/alpine:3", { architecture: "arm64" }, { wait: true });
  expect((await client.disk.pin(arm)).pinned).toEqual({ on: [], workers: 0 });
});

test("a pin answers at once with what a worker still waits for", async () => {
  const point = { id: "pnt_p1", of: "mch_m1", shape: { cpus: 1, memory: 1024 ** 3, kind: "KIND_OCI", devices: [] }, disks: [{ name: "boot", disk: "dsk_frozen" }], ready: true };
  const asked: string[] = [];
  cluster = await control({
    handlers: {
      "Point.Pin": ({ request }) => {
        asked.push(`pin ${request["point"]}`);
        return { ...point, pinned: { on: ["worker-1"], workers: 2, waiting: "worker-2 is fetching it" } };
      },
      "Point.Unpin": ({ request }) => {
        asked.push(`unpin ${request["point"]}`);
        return point;
      },
    },
  });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  expect((await client.point.pin("pnt_p1")).pinned).toEqual({ on: ["worker-1"], workers: 2, waiting: "worker-2 is fetching it" });
  expect((await client.point.unpin("pnt_p1")).pinned).toBeUndefined();
  expect(asked).toEqual(["pin pnt_p1", "unpin pnt_p1"]);
});

test("a pin a worker has no room for is refused, naming the worker and what it lacks", async () => {
  cluster = await control({
    handlers: {
      "Disk.Pin": () => {
        throw new Failed("exhausted", "a worker's own disk has no room to keep all of it", { worker: "worker-2", lacks: 3 * 1024 ** 3 }, "virtax.machine.NoRoomToPin");
      },
    },
  });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const caught = await client.disk.pin("dsk_1").then(
    () => undefined,
    (error: unknown) => error,
  );
  expect(caught).toBeInstanceOf(VirtaxError);
  expect((caught as VirtaxError).failure).toEqual({
    class: "exhausted",
    code: "no-room-to-pin",
    worker: "worker-2",
    lacks: 3 * 1024 ** 3,
    message: "a worker's own disk has no room to keep all of it",
  });
});

test("a pin to chosen workers says which, and a worker of another architecture is refused", async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const disk = await client.disk.fromImage("docker.io/library/alpine:3", {}, { wait: true });
  expect((await client.disk.pin(disk, { on: ["worker-2"] })).pinned).toEqual({ on: ["worker-2"], to: ["worker-2"], workers: 1 });
  expect((await client.disk.pin(disk)).pinned).toEqual({ on: ["worker-1", "worker-2"], workers: 2 });
  const arm = await client.disk.fromImage("docker.io/library/alpine:3", { architecture: "arm64" }, { wait: true });
  const refused = await client.disk.pin(arm, { on: ["worker-1"] }).then(
    () => undefined,
    (error: unknown) => (error as VirtaxError).failure,
  );
  expect(refused).toEqual({ class: "conflict", code: "worker-other-architecture", worker: "worker-1", architecture: "x86-64", pinned: "arm64", message: "the worker is of another architecture than what is pinned" });
  const missing = await client.disk.pin(disk, { on: ["worker-9"] }).then(
    () => undefined,
    (error: unknown) => (error as VirtaxError).failure,
  );
  expect(missing).toMatchObject({ class: "missing", code: "no-such-node", node: "worker-9" });
});

test("a pin or an unpin before the cluster agrees to its rules is refused as rules-not-agreed, for disks and points alike", async () => {
  const rules = () => {
    throw new Failed("unavailable", "the cluster's nodes do not all run a build that can do this yet", { needs: 9, agreed: 8, waits_for: ["worker-2"] }, "virtax.control.machine.RulesNotAgreed");
  };
  cluster = await control({ handlers: { "Disk.Pin": rules, "Disk.Unpin": rules, "Point.Pin": rules, "Point.Unpin": rules } });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const failureOf = (call: Promise<unknown>) =>
    call.then(
      () => undefined,
      (error: unknown) => (error as VirtaxError).failure,
    );
  const expected: Failure = { class: "unavailable", code: "rules-not-agreed", needs: 9, agreed: 8, waitsFor: ["worker-2"], message: "the cluster's nodes do not all run a build that can do this yet" };
  expect(await failureOf(client.disk.pin("dsk_1"))).toEqual(expected);
  expect(await failureOf(client.disk.unpin("dsk_1"))).toEqual(expected);
  expect(await failureOf(client.point.pin("pnt_1", { on: ["worker-2"] }))).toEqual(expected);
  expect(await failureOf(client.point.unpin("pnt_1"))).toEqual(expected);
});
