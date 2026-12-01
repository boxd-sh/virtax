import { afterEach, expect, test } from "bun:test";
import { connect, type Client } from "@virtax/sdk";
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
