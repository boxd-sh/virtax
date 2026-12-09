import { afterEach, expect, test } from "bun:test";
import { connect, failed, VirtaxError, type Client } from "@virtax/sdk";
import { fake, type Fake } from "../src/testing/fake.js";

const open: Fake[] = [];
const clients: Client[] = [];
const saved = { api: process.env["VIRTAX_API"], key: process.env["VIRTAX_API_KEY"] };

afterEach(async () => {
  for (const client of clients.splice(0)) await client.close();
  for (const server of open.splice(0)) await server.close();
  for (const [name, value] of [["VIRTAX_API", saved.api], ["VIRTAX_API_KEY", saved.key]] as const) {
    if (value === undefined) delete process.env[name];
    else process.env[name] = value;
  }
});

const network = { id: "net_n1", name: "office", labels: {}, tags: [], made: { seconds: 1, nanos: 0 } };

async function served(): Promise<Fake> {
  const server = await fake({ "Network.Get": () => network });
  open.push(server);
  return server;
}

test("connect with nothing given reads the API from VIRTAX_API and the key from VIRTAX_API_KEY, as vx does", async () => {
  const server = await served();
  process.env["VIRTAX_API"] = "api.virtax.example";
  process.env["VIRTAX_API_KEY"] = "secret-from-env";
  const client = await connect();
  clients.push(client);
  await client.network.get("net_n1");
  expect(server.calls.filter((call) => call.method === "Network.Get").map((call) => call.authorization)).toEqual(["Bearer secret-from-env"]);
});

test("what the call gives wins over the environment", async () => {
  const server = await served();
  process.env["VIRTAX_API"] = "not a name";
  process.env["VIRTAX_API_KEY"] = "secret-from-env";
  const client = await connect({ endpoint: "api.virtax.example", apiKey: "secret-given" });
  clients.push(client);
  await client.network.get("net_n1");
  expect(server.calls.filter((call) => call.method === "Network.Get").map((call) => call.authorization)).toEqual(["Bearer secret-given"]);
});

test("an empty variable counts as not set", async () => {
  const server = await served();
  process.env["VIRTAX_API_KEY"] = "";
  const client = await connect({ endpoint: "api.virtax.example" });
  clients.push(client);
  await client.network.get("net_n1");
  expect(server.calls.filter((call) => call.method === "Network.Get").map((call) => call.authorization)).toEqual([undefined]);
});

test("with no API given or set, connect fails at once, invalid, naming VIRTAX_API, and calls nothing", async () => {
  const server = await served();
  process.env["VIRTAX_API"] = "";
  const error = await connect().catch((caught: unknown) => caught);
  expect(failed(error, "invalid")).toBe(true);
  expect((error as VirtaxError).message).toContain("VIRTAX_API");
  expect(server.calls).toEqual([]);
});
