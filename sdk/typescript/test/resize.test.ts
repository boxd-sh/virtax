import { afterEach, expect, test } from "bun:test";
import { connect, GiB, type Client } from "@virtax/sdk";
import { fake, type Fake } from "../src/testing/fake.js";

const open: Fake[] = [];
const clients: Client[] = [];

afterEach(async () => {
  for (const client of clients.splice(0)) await client.close();
  for (const server of open.splice(0)) await server.close();
});

const resized = {
  id: "mch_m1",
  name: "m",
  shape: { cpus: 4, memory: 8 * 2 ** 30, kind: "KIND_OCI", devices: [{ block: { name: "boot", disk: "dsk_b" } }] },
  phase: "PHASE_RUNNING",
  wanted: "PHASE_RUNNING",
  on: "worker-1",
};

test("resize asks for what the machine is to have with the one call Machine.Resize", async () => {
  const server = await fake({ "Machine.Resize": () => resized });
  open.push(server);
  const client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  clients.push(client);
  server.calls.splice(0);
  const machine = await client.machine.resize("mch_m1", { cpus: 4, memory: GiB(8) });
  expect([machine.cpus, machine.memory]).toEqual([4, GiB(8)]);
  await client.machine.resize(machine, { cpus: 2 });
  expect(server.calls.map((call) => [call.method, call.request])).toEqual([
    ["Machine.Resize", expect.objectContaining({ machine: "mch_m1", cpus: 4, memory: GiB(8) })],
    ["Machine.Resize", expect.objectContaining({ machine: "mch_m1", cpus: 2 })],
  ]);
});
