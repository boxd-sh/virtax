import { afterEach, expect, test } from "bun:test";
import { connect, GiB, type Client } from "@virtax/sdk";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control;
let client: Client;

afterEach(async () => {
  await client.close();
  await cluster.close();
});

test("a lookup and every filter of a list take the thing itself as well as its id", async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const network = await client.network.create({ name: "n" });
  const disk = await client.disk.create({ size: GiB(1) }, { wait: true });
  const machine = await client.machine.create({
    name: "m",
    from: await client.image.oci("docker.io/library/alpine:3"),
    cpus: 1,
    memory: GiB(1),
    devices: [client.machine.device.net({ name: "main", network }), client.machine.device.block({ name: "data", disk })],
  });
  const point = await client.machine.capture(machine);

  expect((await client.network.get(network)).id).toBe(network.id);
  expect((await client.disk.get(disk)).id).toBe(disk.id);
  expect((await client.machine.get(machine)).id).toBe(machine.id);
  expect((await client.point.get(point)).id).toBe(point.id);
  expect((await client.machine.list({ network, disk })).map((found) => found.id)).toEqual([machine.id]);
  expect((await client.point.list({ of: machine })).map((found) => found.id)).toEqual([point.id]);
  expect(await client.port.list({ machine })).toEqual([]);
  expect(await client.host.list({ machine })).toEqual([]);
  expect(await client.gateway.list({ machine })).toEqual([]);

  const asked = cluster.server.calls.map((call) => [call.method, call.request]);
  expect(asked).toContainEqual(["Machine.Get", { machine: machine.id }]);
  expect(asked).toContainEqual(["Point.List", expect.objectContaining({ of: point.of })]);
});
