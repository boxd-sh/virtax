import { afterEach, expect, test } from "bun:test";
import * as grpc from "@grpc/grpc-js";
import { join } from "node:path";
import protobuf from "protobufjs";
import { connect, VirtaxError, type Client, type Disk } from "virtax";
import { fake, type Fake } from "../src/testing/fake.js";

const open: Fake[] = [];
const clients: Client[] = [];

afterEach(async () => {
  for (const client of clients.splice(0)) await client.close();
  for (const server of open.splice(0)) await server.close();
});

async function serve(handlers: Parameters<typeof fake>[0]): Promise<[Client, Fake]> {
  const server = await fake(handlers);
  open.push(server);
  const client = await connect({ endpoint: "api.virtax.example" });
  clients.push(client);
  return [client, server];
}

const never = () => new Promise(() => {});

test("waitForReady, image.oci and host.ready give up when their signal is aborted", async () => {
  const [client] = await serve({ "Disk.Ready": never, "Disk.FromImage": () => ({ id: "dsk_i1" }), "Host.Ready": never });
  const disk = { id: "dsk_d1" } as unknown as Disk;
  for (const waiting of [
    (signal: AbortSignal) => client.waitForReady(disk, { signal }),
    (signal: AbortSignal) => client.image.oci("docker.io/library/postgres:17", { signal }),
    (signal: AbortSignal) => client.host.ready("hst_h1", { signal }),
  ]) {
    const stop = new AbortController();
    const started = Date.now();
    setTimeout(() => stop.abort(new Error("enough")), 100);
    const error = await waiting(stop.signal).catch((caught: unknown) => caught);
    expect((error as Error).message).toBe("enough");
    expect(Date.now() - started).toBeLessThan(2_000);
  }
});

test("a lifecycle call answers what is now wanted, as the API does, without another call", async () => {
  const [client, server] = await serve({
    "Machine.Stop": ({ request }) => ({ machine: request.machine, wanted: "PHASE_STOPPED" }),
    "Machine.Hibernate": ({ request }) => ({ machine: request.machine, wanted: "PHASE_HIBERNATED" }),
  });
  expect(await client.machine.stop("mch_m1", { force: true })).toEqual({ machine: "mch_m1", wanted: "stopped" });
  expect(await client.machine.hibernate("mch_m1")).toEqual({ machine: "mch_m1", wanted: "hibernated" });
  expect(server.calls.map((call) => call.method).filter((method) => method.startsWith("Machine."))).toEqual(["Machine.Stop", "Machine.Hibernate"]);
});

test("file operations carry the user they are done as", async () => {
  const entry = {};
  const [client, server] = await serve({ "Fs.Stat": () => entry, "Fs.Mkdir": () => ({}), "Fs.Remove": () => ({}) });
  await client.machine.fs.stat("mch_m1", "/f", { user: "postgres" });
  await client.machine.fs.mkdir("mch_m1", "/d", { mode: 0o700, user: "root" });
  await client.machine.fs.remove("mch_m1", "/d", { user: "root" });
  await client.machine.fs.stat("mch_m1", "/f");
  expect(server.calls.filter((call) => call.method.startsWith("Fs.")).map((call) => (call.request as { user?: string }).user || undefined)).toEqual(["postgres", "root", "root", undefined]);
});

test("moving relays Machine.Moving as the worker tells it, every step and field, and asks nothing else", async () => {
  const going = { machine: "mch_m1", from: "worker-1", to: "worker-2" };
  const [client, server] = await serve({
    "Machine.Moving": (call: { write(message: object): void }) => {
      call.write({ ...going, step: "STEP_PREPARING" });
      call.write({ ...going, step: "STEP_COPYING_MEMORY", round: 0, remaining: 2 ** 33 });
      call.write({ ...going, step: "STEP_SWITCHING_OVER", round: 1, remaining: 0 });
      call.write({ ...going, step: "STEP_DONE", held_still: 41 });
    },
  });
  const before = server.calls.length;
  const seen: unknown[] = [];
  for await (const progress of client.machine.moving("mch_m1")) seen.push(progress);
  expect(seen).toEqual([
    { ...going, step: "preparing" },
    { ...going, step: "copying-memory", round: 0, remaining: 2 ** 33 },
    { ...going, step: "switching-over", round: 1, remaining: 0 },
    { ...going, step: "done", heldStill: 41 },
  ]);
  expect(server.calls.slice(before).map((call) => call.method)).toEqual(["Machine.Moving"]);
  const [failing] = await serve({
    "Machine.Moving": (call: { write(message: object): void }) => {
      call.write({ ...going, step: "STEP_PREPARING" });
      call.write({ ...going, step: "STEP_FAILED", why: "the worker it was going to left" });
    },
  });
  const failed: unknown[] = [];
  for await (const progress of failing.machine.moving("mch_m1")) failed.push(progress);
  expect(failed.at(-1)).toEqual({ ...going, step: "failed", why: "the worker it was going to left" });
});

test("while an older control node still sends the worker's NotMoving, a caller gets the failure untyped, with control's sentence", async () => {
  const reach = new protobuf.Root();
  reach.loadSync(join(import.meta.dir, "../../../worker/bin/proto/virtax/worker/reach.proto"), { keepCase: true });
  const told = reach.lookupType("virtax.worker.NotMoving");
  const status = new protobuf.Root().add(
    new protobuf.Type("Status")
      .add(new protobuf.Field("code", 1, "int32"))
      .add(new protobuf.Field("message", 2, "string"))
      .add(new protobuf.Field("details", 3, "Any", "repeated"))
      .add(new protobuf.Type("Any").add(new protobuf.Field("type_url", 1, "string")).add(new protobuf.Field("value", 2, "bytes"))),
  ).lookupType("Status");
  const bytes = status
    .encode(status.fromObject({ code: grpc.status.FAILED_PRECONDITION, message: "the machine is not moving", details: [{ type_url: "type.googleapis.com/virtax.worker.NotMoving", value: told.encode(told.fromObject({ machine: "mch_m1" })).finish() }] }))
    .finish();
  const [client] = await serve({
    "Machine.Moving": () => {
      const metadata = new grpc.Metadata();
      metadata.set("grpc-status-details-bin", Buffer.from(bytes));
      throw Object.assign(new Error("the machine is not moving"), { code: grpc.status.FAILED_PRECONDITION, details: "the machine is not moving", metadata });
    },
  });
  const caught = await (async () => {
    for await (const _ of client.machine.moving("mch_m1"));
  })().then(
    () => undefined,
    (error: unknown) => error,
  );
  expect(caught).toBeInstanceOf(VirtaxError);
  expect((caught as VirtaxError).failure).toEqual({ class: "conflict", code: "the-machine-is-not-moving", proposed: true, message: "the machine is not moving" } as never);
});
