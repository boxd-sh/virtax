import { afterEach, beforeEach, expect, test } from "bun:test";
import { connect, GiB, VirtaxError, type Client, type OciMachine } from "virtax";
import { Wire } from "../src/internal/wire.js";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control;
let client: Client;
let machine: OciMachine;

beforeEach(async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const network = await client.network.create({});
  machine = await client.machine.create({ cpus: 1, memory: GiB(1), from: await client.image.oci("docker.io/library/alpine:3"), devices: [client.machine.device.net({ network })] });
});

afterEach(async () => {
  await client.close();
  await cluster.close();
});

async function failure(promise: Promise<unknown>): Promise<unknown> {
  const caught = await promise.then(
    () => undefined,
    (error: unknown) => error,
  );
  expect(caught).toBeInstanceOf(VirtaxError);
  return (caught as VirtaxError).failure;
}

test("the fake names what a Machine call leaves out as control does, before it looks at the names", async () => {
  const net = machine.devices.find((device) => device.kind === "net")!.name;
  expect(await failure(client.machine.setNames(machine, "", ["a.internal"]))).toMatchObject({ code: "not-given", field: "net" });
  expect(await failure(client.machine.setNames(machine, net, [""]))).toMatchObject({ code: "not-given", field: "names[0]" });
  expect(await failure(client.machine.setNames("mch_none", net, ["a.internal", ""]))).toMatchObject({ code: "not-given", field: "names[1]" });
  const wire = new Wire("api.virtax.example", "key-1");
  await wire.open();
  try {
    const answer = await wire.unary("Machine", "Create", { devices: [], described: { name: "x" } }).then(
      () => undefined,
      (caught: unknown) => (caught as VirtaxError).failure,
    );
    expect(answer).toMatchObject({ code: "not-given", field: "start" });
  } finally {
    wire.close();
  }
});
