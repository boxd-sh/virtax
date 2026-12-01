import { afterEach, expect, test } from "bun:test";
import { connect, failed, VirtaxError, type Client } from "@virtax/sdk";
import { fake, Failed, type Fake } from "./fake.js";

const open: Fake[] = [];
const clients: Client[] = [];

afterEach(async () => {
  for (const client of clients.splice(0)) await client.close();
  for (const server of open.splice(0)) await server.close();
});

async function serve(handlers: Parameters<typeof fake>[0], at?: Parameters<typeof fake>[1]): Promise<Fake> {
  const server = await fake(handlers, at);
  open.push(server);
  return server;
}

async function client(options: { apiKey?: string; session?: string } = {}): Promise<Client> {
  const made = await connect({ endpoint: "api.virtax.example", ...options });
  clients.push(made);
  return made;
}

const network = { id: "n1", name: "office", labels: { team: "a" }, tags: [], made: { seconds: 1, nanos: 0 } };

test("every call carries the API key as a bearer", async () => {
  const server = await serve({ "Network.Get": () => network });
  const c = await client({ apiKey: "secret-1" });
  const got = await c.network.get("net_n1");
  expect(got).toEqual({ id: "net_n1", name: "office", labels: { team: "a" } });
  const calls = server.calls.filter((call) => call.method === "Network.Get");
  expect(calls.map((call) => call.authorization)).toEqual(["Bearer secret-1"]);
  expect(calls[0]?.request).toMatchObject({ network: "n1" });
});

test("a session's token is carried the same way, and no proof carries nothing", async () => {
  const server = await serve({ "Network.Get": () => network });
  await (await client({ session: "token-1" })).network.get("net_n1");
  await (await client()).network.get("net_n1");
  expect(server.calls.filter((call) => call.method === "Network.Get").map((call) => call.authorization)).toEqual(["Bearer token-1", undefined]);
});

test("a failure with its fields as JSON details has its class, its code and its fields", async () => {
  await serve({
    "Machine.Get": () => {
      throw new Failed("missing", "no such machine", { machine: "m9" });
    },
  });
  const error = await (await client()).machine.get("mch_m9").catch((caught: unknown) => caught);
  expect(failed(error, "missing")).toBe(true);
  expect((error as VirtaxError).failure).toEqual({ class: "missing", code: "no-such-machine", machine: "mch_m9", message: "no such machine" });
});

test("a failure with its detail as a google.rpc.Status is read too", async () => {
  await serve({
    "Disk.Remove": () => {
      throw new Failed("conflict", "a point still has the disk", { disk: "d1", point: "p1" }, "virtax.machine.DiskHeld");
    },
  });
  const error = await (await client()).disk.remove("dsk_d1").catch((caught: unknown) => caught);
  expect(failed(error, "conflict")).toBe(true);
  expect((error as VirtaxError).failure).toEqual({ class: "conflict", code: "disk-held-by-point", disk: "dsk_d1", point: "pnt_p1", message: "a point still has the disk" });
});

test("a failure without details takes its code from its reason", async () => {
  await serve({
    "Machine.Wake": () => {
      throw new Failed("exhausted", "no worker has room for the machine");
    },
  });
  const error = await (await client()).machine.wake("mch_m1").catch((caught: unknown) => caught);
  expect((error as VirtaxError).failure).toMatchObject({ class: "exhausted", code: "no-room" });
});

test("an operation the server does not answer yet is unavailable", async () => {
  await serve({});
  const error = await (await client()).network.list().catch((caught: unknown) => caught);
  expect(failed(error, "unavailable")).toBe(true);
  expect((error as VirtaxError).failure.code as string).toBe("unimplemented");
});

test("what the sketch has and the API does not fails with not-in-api", async () => {
  await serve({});
  const c = await client();
  const error = await c.cluster.totals().catch((caught: unknown) => caught);
  expect(failed(error, "invalid")).toBe(true);
  expect((error as VirtaxError).failure.code as string).toBe("not-in-api");
});

test("an id of the wrong kind is refused before anything is called", async () => {
  const server = await serve({});
  const c = await client();
  const error = await c.machine.get("dsk_x" as `mch_${string}`).catch((caught: unknown) => caught);
  expect((error as VirtaxError).failure.code as string).toBe("not-an-id");
  expect(server.calls.filter((call) => call.method === "Machine.Get")).toEqual([]);
});

test("calls go to the leader once it is known", async () => {
  const leader = await serve({ "Network.Get": () => network }, { address: "127.0.0.1", dial: false });
  const other = await serve(
    {
      "Cluster.Nodes": () => ({ controls: [{ name: "c1", at: "127.0.0.1" }, { name: "c2", at: "127.0.0.2" }], members: [], leader: "c1" }),
      "Network.Get": () => network,
    },
    { address: "127.0.0.2", port: leader.port },
  );
  const c = await client();
  await Bun.sleep(100);
  await c.network.get("net_n1");
  expect(leader.calls.map((call) => call.method)).toContain("Network.Get");
  expect(other.calls.map((call) => call.method)).toEqual(["Cluster.Nodes"]);
});

test("a stream of events arrives as the sketch's events", async () => {
  await serve({
    "Cluster.Events": (call) => {
      call.write({ at: 1, time: { seconds: 10, nanos: 0 }, machine_phase: { machine: "m1", from: "PHASE_STOPPED", to: "PHASE_RUNNING" } });
      call.write({ at: 2, time: { seconds: 11, nanos: 0 }, changed: { of: "OF_HOST", id: "h1", gone: false } });
      call.write({ at: 3, time: { seconds: 12, nanos: 0 }, node_health: { node: "w1", to: "TO_DEAD" } });
    },
  });
  const events = [];
  for await (const event of (await client()).events.watch({ after: 0 })) events.push(event);
  expect(events).toEqual([
    { at: 1, time: new Date(10_000), what: "machine-phase", machine: "mch_m1", from: "stopped", to: "running" },
    { at: 3, time: new Date(12_000), what: "node-health", node: "w1", health: "dead" },
  ]);
});

test("a command runs inside with its input, and its output and exit come back", async () => {
  const server = await serve({
    "Inside.Exec": (call) =>
      new Promise<void>((resolve) => {
        let typed = "";
        call.on("data", (request: any) => {
          if (request.start) call.write({ output: Buffer.from(`ran ${request.start.exec.command.join(" ")}\n`) });
          else if (request.typed?.bytes) typed += Buffer.from(request.typed.bytes).toString();
          else if (request.typed?.end) {
            call.write({ errors: Buffer.from(typed) });
            call.write({ exited: { code: 3 } });
            resolve();
          }
        });
      }),
  });
  const result = await (await client()).machine.exec("mch_m1", ["uname", "-a"], { input: "hello", timeout: 5 });
  expect(new TextDecoder().decode(result.output)).toBe("ran uname -a\n");
  expect(new TextDecoder().decode(result.errors)).toBe("hello");
  expect(result.code).toBe(3);
  expect(server.calls.find((call) => call.method === "Inside.Exec")).toBeDefined();
});
