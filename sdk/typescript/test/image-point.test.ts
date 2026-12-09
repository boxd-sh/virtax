import { afterEach, expect, test } from "bun:test";
import { connect, type Client, type OciPoint } from "@virtax/sdk";
import { fake, type Fake } from "../src/testing/fake.js";

const open: Fake[] = [];
const clients: Client[] = [];

afterEach(async () => {
  for (const client of clients.splice(0)) await client.close();
  for (const server of open.splice(0)) await server.close();
});

const shape = { cpus: 1, memory: 1 << 30, kind: "KIND_OCI", devices: [{ block: { name: "boot", disk: "dsk_frozen" } }] };
const point = { id: "pnt_p1", of: "mch_m1", shape, disks: [{ name: "boot", disk: "dsk_frozen" }], ready: false };

async function serve(): Promise<[Client, Fake]> {
  const server = await fake({
    "Point.Get": () => point,
    "Point.Ready": () => ({ ...point, ready: true }),
    "Disk.Copy": () => ({ id: "dsk_copy", size: 1 << 30, ready: false }),
    "Disk.Ready": () => ({ id: "dsk_copy", size: 1 << 30, ready: true }),
  });
  open.push(server);
  const client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  clients.push(client);
  return [client, server];
}

async function captured(client: Client): Promise<OciPoint> {
  return (await client.point.get("pnt_p1")) as OciPoint;
}

test("image.point waits for the point, then copies its boot disk and waits for the copy", async () => {
  const [client, server] = await serve();
  const from = await client.image.point(await captured(client));
  expect(from).toEqual({ kind: "oci", point: "pnt_p1", disk: "dsk_copy" });
  expect(server.calls.map((call) => call.method).filter((method) => method !== "Cluster.Nodes" && method !== "Point.Get")).toEqual(["Point.Ready", "Disk.Copy", "Disk.Ready"]);
});

test("given a disk, image.point waits for the point and copies nothing", async () => {
  const [client, server] = await serve();
  const from = await client.image.point(await captured(client), { disk: "dsk_mine" });
  expect(from).toEqual({ kind: "oci", point: "pnt_p1", disk: "dsk_mine" });
  expect(server.calls.map((call) => call.method).filter((method) => method !== "Cluster.Nodes" && method !== "Point.Get")).toEqual(["Point.Ready"]);
});
