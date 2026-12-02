import { afterEach, expect, test } from "bun:test";
import { connect, type Client, type Disk } from "@virtax/sdk";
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

function placed(fields: Record<string, unknown> = {}) {
  return {
    id: "mch_m1",
    name: "web",
    shape: {
      cpus: 1,
      memory: 1 << 30,
      kind: "KIND_OCI",
      devices: [
        { block: { name: "boot", disk: "dsk_boot" } },
        { block: { name: "data", disk: "dsk_data" } },
        { net: { name: "eth0", network: "net_n1", address: "10.0.0.2", egress: { everything: true } } },
      ],
    },
    phase: "PHASE_RUNNING",
    wanted: "PHASE_RUNNING",
    on: "worker-1",
    ...fields,
  };
}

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

test("moving says a move is being made and then where it ended", async () => {
  let gets = 0;
  const [client] = await serve({
    "Machine.Get": () => {
      gets += 1;
      return gets === 1 ? placed({ moving: "worker-2" }) : gets === 2 ? placed({ moving: "worker-2" }) : placed({ on: "worker-2" });
    },
  });
  const seen = [];
  for await (const progress of client.machine.moving("mch_m1")) seen.push(progress);
  expect(seen).toEqual([
    { machine: "mch_m1", from: "worker-1", to: "worker-2", step: "preparing" },
    { machine: "mch_m1", from: "worker-1", to: "worker-2", step: "done" },
  ]);
  gets = 0;
  const [other] = await serve({ "Machine.Get": () => (++gets === 1 ? placed({ moving: "worker-2" }) : placed()) });
  const called = [];
  for await (const progress of other.machine.moving("mch_m1")) called.push(progress.step);
  expect(called).toEqual(["preparing", "failed"]);
  const [still] = await serve({ "Machine.Get": () => placed() });
  for await (const progress of still.machine.moving("mch_m1")) throw new Error(`nothing moves, yet ${progress.step}`);
});
