import { afterEach, expect, test } from "bun:test";
import { connect, type Client } from "@virtax/sdk";
import { control, type Control } from "../src/testing/control.js";
import { fake, type Fake } from "../src/testing/fake.js";

let cluster: Control | undefined;
let server: Fake | undefined;
let client: Client | undefined;

afterEach(async () => {
  await client?.close();
  await cluster?.close();
  await server?.close();
});

test("a machine shows a start that was called off", async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const network = await client.network.create({});
  const machine = await client.machine.create({ cpus: 1, memory: 1024 ** 3, from: await client.image.oci("docker.io/library/alpine:3"), devices: [client.machine.device.net({ network })] });
  const why = "the point it was to carry on from has failed";
  Object.assign(cluster.state.machines.get(machine.id), { called_off: { doing: "DOING_START", why, at: { seconds: 1_798_761_600, nanos: 0 } } });
  expect((await client.machine.get(machine.id)).calledOff).toEqual({ doing: "start", why, at: new Date(1_798_761_600_000) });
});

test("the events tell of a start that was called off", async () => {
  server = await fake({
    "Cluster.Events": (call) => {
      call.write({ at: 1, time: { seconds: 10, nanos: 0 }, machine_called_off: { machine: "mch_m1", doing: "DOING_START", why: "the point is gone" } });
    },
  });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const events = [];
  for await (const event of client.events.watch({ after: 0 })) events.push(event);
  expect(events).toEqual([{ at: 1, time: new Date(10_000), what: "machine-called-off", machine: "mch_m1", doing: "start", why: "the point is gone" }]);
});
