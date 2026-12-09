import { afterEach, expect, test } from "bun:test";
import { connect, type Client } from "@virtax/sdk";
import { fake, type Fake } from "../src/testing/fake.js";

const open: Fake[] = [];
const clients: Client[] = [];

afterEach(async () => {
  for (const client of clients.splice(0)) await client.close();
  for (const server of open.splice(0)) await server.close();
});

const making = { id: "dsk_d1", size: 2 ** 30, ready: false, waiting: "the image is being fetched" };
const made = { id: "dsk_d1", size: 2 ** 30, ready: true };

async function serve(): Promise<[Client, Fake]> {
  const server = await fake({ "Disk.FromImage": () => making, "Disk.FromUrl": () => making, "Disk.Ready": () => made });
  open.push(server);
  const client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  clients.push(client);
  server.calls.splice(0);
  return [client, server];
}

test("a disk from an image answers at once, not ready yet, with the one call Disk.FromImage", async () => {
  const [client, server] = await serve();
  const disk = await client.disk.fromImage("docker.io/library/nginx:1.27", { name: "web", credentials: "rgc_c1" });
  expect(disk).toMatchObject({ id: "dsk_d1", ready: false, waiting: "the image is being fetched" });
  expect(server.calls.map((call) => [call.method, call.request])).toEqual([
    ["Disk.FromImage", expect.objectContaining({ image: "docker.io/library/nginx:1.27", credential: "rgc_c1", described: expect.objectContaining({ name: "web" }) })],
  ]);
});

test("a disk from a URL answers at once, not ready yet, with the one call Disk.FromUrl", async () => {
  const [client, server] = await serve();
  const disk = await client.disk.fromUrl("https://example.com/debian.raw", { name: "debian" });
  expect(disk).toMatchObject({ id: "dsk_d1", ready: false });
  expect(server.calls.map((call) => [call.method, call.request])).toEqual([["Disk.FromUrl", expect.objectContaining({ url: "https://example.com/debian.raw", described: expect.objectContaining({ name: "debian" }) })]]);
});

test("with a wait, a disk from an image or a URL answers once it is ready, through Disk.Ready", async () => {
  const [client, server] = await serve();
  expect(await client.disk.fromImage("docker.io/library/nginx:1.27", {}, { wait: true })).toMatchObject({ id: "dsk_d1", ready: true });
  expect(await client.disk.fromUrl("https://example.com/debian.raw", {}, { wait: true })).toMatchObject({ id: "dsk_d1", ready: true });
  expect(server.calls.map((call) => call.method)).toEqual(["Disk.FromImage", "Disk.Ready", "Disk.FromUrl", "Disk.Ready"]);
});
