import { afterEach, expect, test } from "bun:test";
import { connect, failed, type Client } from "@virtax/sdk";
import { fake, type Fake } from "../src/testing/fake.js";

const open: Fake[] = [];
const clients: Client[] = [];

afterEach(async () => {
  for (const client of clients.splice(0)) await client.close();
  for (const server of open.splice(0)) await server.close();
});

const shape = { cpus: 1, memory: 1 << 30, kind: "KIND_OCI", devices: [{ block: { name: "boot", disk: "dsk_b" } }] };
const taken = { id: "pnt_p1", of: "mch_m1", shape, disks: [{ name: "boot", disk: "dsk_frozen" }], ready: false };

async function serve(ready: object): Promise<[Client, Fake]> {
  const server = await fake({ "Machine.Capture": () => taken, "Point.Ready": () => ready });
  open.push(server);
  const client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  clients.push(client);
  server.calls.splice(0);
  return [client, server];
}

test("a capture answers at once, and with a wait once the point is ready, through Point.Ready", async () => {
  const [client, server] = await serve({ ...taken, ready: true });
  expect((await client.machine.capture("mch_m1")).ready).toBe(false);
  expect((await client.machine.capture("mch_m1", {}, { wait: true })).ready).toBe(true);
  expect(server.calls.map((call) => call.method)).toEqual(["Machine.Capture", "Machine.Capture", "Point.Ready"]);
});

test("a wait on a capture ends with why when the point could not be kept", async () => {
  const [client] = await serve({ ...taken, failed: "its machine stopped before the point's state was kept" });
  const error = await client.machine.capture("mch_m1", {}, { wait: true }).catch((caught: unknown) => caught);
  expect(failed(error, "conflict")).toBe(true);
  expect((error as { failure: { code: string; why: string } }).failure).toMatchObject({ code: "point-failed", why: "its machine stopped before the point's state was kept" });
});
