import { afterEach, expect, test } from "bun:test";
import { connect, id, type Client } from "virtax";
import { fake, type Fake } from "../src/testing/fake.js";

const open: Fake[] = [];
const clients: Client[] = [];

afterEach(async () => {
  for (const client of clients.splice(0)) await client.close();
  for (const server of open.splice(0)) await server.close();
});

test("the client has no plugins, since the control API has none", async () => {
  open.push(await fake({}));
  const client = await connect({ endpoint: "api.virtax.example" });
  clients.push(client);
  // @ts-expect-error the control API has no plugins
  expect(client.plugin).toBeUndefined();
  // @ts-expect-error nor ids of plugins
  expect(id.plugin).toBeUndefined();
  expect(id.kind("plg_0123456789abcdef")).toBeUndefined();
});
