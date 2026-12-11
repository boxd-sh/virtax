import { afterEach, expect, test } from "bun:test";
import { connect, GiB, VirtaxError, type Client } from "@virtax/sdk";
import { outsideNow, outsideWith } from "../src/internal/wire.js";
import { control, type Control } from "../src/testing/control.js";
import { fake } from "../src/testing/fake.js";

let cluster: Control | undefined;
let client: Client | undefined;

afterEach(async () => {
  await client?.close();
  await cluster?.close();
  client = undefined;
  cluster = undefined;
  outsideWith(undefined);
});

test("waiting for a disk of a failed point ends with why, as for a disk that could not be made", async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const network = await client.network.create({});
  const machine = await client.machine.create({ cpus: 1, memory: GiB(1), from: await client.image.oci("docker.io/library/alpine:3"), devices: [client.machine.device.net({ network })] });
  const point = await client.machine.capture(machine);
  cluster.state.points.get(point.id)["failed"] = "its machine stopped before the point's state was kept";
  const frozen = await client.disk.get(point.disks["boot"]!);
  const ended = await Promise.race([
    client.waitForReady(frozen).then(
      () => "ready",
      (error: unknown) => error,
    ),
    new Promise((later) => setTimeout(() => later("still waiting"), 5_000)),
  ]);
  expect(ended).toBeInstanceOf(VirtaxError);
  expect((ended as VirtaxError).failure).toMatchObject({ class: "unavailable", code: "not-made", message: "its machine stopped before the point's state was kept" });
});

test("a fake that is closed puts back the TLS a test set for https:// endpoints", async () => {
  const own = { port: 8443, roots: Buffer.from("a test's own authority") };
  outsideWith(own);
  const server = await fake({});
  expect(outsideNow()).not.toBe(own);
  await server.close();
  expect(outsideNow()).toBe(own);
});
