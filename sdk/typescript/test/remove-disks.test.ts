import { afterEach, expect, test } from "bun:test";
import { connect, GiB, type Client, type DiskId, type OciMachine } from "@virtax/sdk";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control;
let client: Client;

afterEach(async () => {
  await client.close();
  await cluster.close();
});

async function stopped(): Promise<[OciMachine, DiskId, DiskId]> {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const network = await client.network.create({});
  const data = await client.disk.create({ size: GiB(1) }, { wait: true });
  const machine = await client.machine.create({
    from: await client.image.oci("docker.io/library/alpine:3"),
    devices: [client.machine.device.net({ network }), client.machine.device.block({ name: "data", disk: data })],
  });
  await client.machine.stop(machine, { wait: true });
  const boot = machine.shape.devices.find((device) => device.name === "boot")!;
  return [machine, (boot as { disk: DiskId }).disk, data.id];
}

test("removing a machine answers the disks it leaves, its boot disk first", async () => {
  const [machine, boot, data] = await stopped();
  expect(await client.machine.remove(machine)).toEqual({ removed: machine.id, left: [boot, data] });
  expect((await client.disk.list()).map((disk) => disk.id).sort()).toEqual([boot, data].sort());
});

test("with disks boot, the boot disk is removed after the machine and the others are left", async () => {
  const [machine, boot, data] = await stopped();
  expect(await client.machine.remove(machine, { disks: "boot" })).toEqual({ removed: machine.id, disks: [boot], left: [data] });
  expect((await client.disk.list()).map((disk) => disk.id)).toEqual([data]);
});

test("with disks all, every disk it had is removed after it", async () => {
  const [machine, boot, data] = await stopped();
  expect(await client.machine.remove(machine, { disks: "all" })).toEqual({ removed: machine.id, disks: [boot, data], left: [] });
  const calls = cluster.server.calls.map((call) => call.method);
  expect(calls.slice(calls.indexOf("Machine.Remove"))).toEqual(["Machine.Remove", "Disk.Remove", "Disk.Remove"]);
  expect(await client.disk.list()).toEqual([]);
});

test("with disks asked for, an answer that names no disk removes none and fails with disks-not-said", async () => {
  const { fake } = await import("../src/testing/fake.js");
  const old = await fake({ "Machine.Remove": ({ request }: { request: { machine: string } }) => ({ removed: request.machine }) });
  const before = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  try {
    expect(await before.machine.remove("mch_m1")).toEqual({ removed: "mch_m1", left: [] });
    const error = await before.machine.remove("mch_m1", { disks: "all" }).catch((caught: unknown) => caught);
    expect((error as { failure: unknown }).failure).toMatchObject({ class: "unavailable", code: "disks-not-said", machine: "mch_m1" });
    expect(old.calls.map((call) => call.method).filter((method) => method === "Disk.Remove")).toEqual([]);
  } finally {
    await before.close();
    await old.close();
  }
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
});
