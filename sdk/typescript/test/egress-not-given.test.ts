import { afterEach, beforeEach, expect, test } from "bun:test";
import { connect, type Client } from "virtax";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control;
let client: Client;

beforeEach(async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
});

afterEach(async () => {
  await client.close();
  await cluster.close();
});

// A net given without an egress sends none: the cluster takes it as everything, or, for a machine made from a point, as
// what the net of its name let out at the point. A cluster before that reads none as everything. One given goes as given.
test("a net given without an egress sends none, and one given an egress sends it", async () => {
  const { device } = client.machine;
  const network = await client.network.create({ name: "egress" });
  await client.machine.create({
    name: "web",
    from: await client.image.oci("docker.io/library/nginx:1.29"),
    devices: [device.net({ name: "main", network }), device.net({ name: "back", network, egress: false })],
  });
  const asked = cluster.server.calls.find((call) => call.method === "Machine.Create")!.request as {
    devices: { net?: { name: string; egress?: unknown } }[];
  };
  const nets = Object.fromEntries(asked.devices.flatMap((one) => (one.net ? [[one.net.name, one.net.egress ?? null]] : [])));
  expect(nets["main"]).toBeNull();
  expect(nets["back"]).toMatchObject({ everything: false });
});
