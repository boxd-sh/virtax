import { afterEach, expect, test } from "bun:test";
import { connect, GiB, type Client } from "@virtax/sdk";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control;
let client: Client;

afterEach(async () => {
  await client.close();
  await cluster.close();
});

async function sizeOf(size: { cpus?: number; memory?: number }): Promise<{ cpus: number; memory: number }> {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const network = await client.network.create({});
  await client.machine.create({ ...size, from: await client.image.oci("docker.io/library/alpine:3"), devices: [client.machine.device.net({ network })] });
  const asked = cluster.server.calls.find((call) => call.method === "Machine.Create")!.request as { start: { oci: { size: { cpus: number; memory: number } } } };
  const { cpus, memory } = asked.start.oci.size;
  return { cpus, memory: Number(memory) };
}

test("a machine made without a size has 1 processor and 1 GiB of memory, as vx gives it", async () => {
  expect(await sizeOf({})).toEqual({ cpus: 1, memory: GiB(1) });
});

test("given one of the two, the other is still its default", async () => {
  expect(await sizeOf({ cpus: 4 })).toEqual({ cpus: 4, memory: GiB(1) });
});

test("given memory alone, the machine has 1 processor", async () => {
  expect(await sizeOf({ memory: GiB(8) })).toEqual({ cpus: 1, memory: GiB(8) });
});
