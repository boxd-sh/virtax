import { afterEach, expect, test } from "bun:test";
import { connect, type Client } from "@virtax/sdk";
import { fake, type Fake } from "../src/testing/fake.js";

const open: Fake[] = [];
const clients: Client[] = [];

afterEach(async () => {
  for (const client of clients.splice(0)) await client.close();
  for (const server of open.splice(0)) await server.close();
});

function placed(id: string) {
  return {
    id,
    name: id,
    shape: {
      cpus: 1,
      memory: 1 << 30,
      kind: "KIND_OCI",
      devices: [
        { block: { name: "boot", disk: `dsk_${id}_boot` } },
        { block: { name: "data", disk: `dsk_${id}_data` } },
        { net: { name: "main", network: "net_n1", address: "10.0.0.2", egress: { everything: true } } },
      ],
    },
    phase: "PHASE_RUNNING",
    wanted: "PHASE_RUNNING",
    on: "worker-1",
  };
}

const elsewhere = {
  "Disk.Get": ({ request }: { request: { disk: string } }) => ({ id: request.disk, size: 2 ** 30 }),
  "Disk.List": () => ({ disks: [] }),
  "Port.List": () => ({ ports: [{ id: "prt_p1", to: { machine: "mch_m1", net: "main", port: 5432 } }] }),
  "Host.List": () => ({ hosts: [{ id: "hst_h1", to: { machine: "mch_m1", port: 80 } }] }),
};

async function serve(handlers: Parameters<typeof fake>[0]): Promise<[Client, () => string[]]> {
  const server = await fake({ ...elsewhere, ...handlers });
  open.push(server);
  const client = await connect({ endpoint: "api.virtax.example" });
  clients.push(client);
  const before = server.calls.length;
  return [client, () => server.calls.slice(before).map((call) => call.method)];
}

test("getting a machine makes the one call Machine.Get, whatever disks, ports and hosts it has", async () => {
  const [client, sent] = await serve({ "Machine.Get": () => placed("mch_m1") });
  const machine = await client.machine.get("mch_m1");
  expect(machine.devices.map((device) => device.name)).toEqual(["boot", "data", "main"]);
  expect(sent()).toEqual(["Machine.Get"]);
});

test("listing machines makes the one call Machine.List, however many machines there are", async () => {
  const [client, sent] = await serve({ "Machine.List": () => ({ machines: [placed("mch_m1"), placed("mch_m2"), placed("mch_m3")] }) });
  expect(await client.machine.list()).toHaveLength(3);
  expect(sent()).toEqual(["Machine.List"]);
});

test("a machine's disks, public ports and hosts are each asked for by a call of their own", async () => {
  const [client, sent] = await serve({ "Machine.Get": () => placed("mch_m1") });
  const machine = await client.machine.get("mch_m1");
  for (const device of machine.devices) if (device.kind === "block") expect((await client.disk.get(device.disk)).size).toBe(2 ** 30);
  expect((await client.port.list({ machine: machine.id })).map((port) => port.id)).toEqual(["prt_p1"]);
  expect((await client.host.list({ machine: machine.id })).map((host) => host.id)).toEqual(["hst_h1"]);
  expect(sent()).toEqual(["Machine.Get", "Disk.Get", "Disk.Get", "Port.List", "Host.List"]);
});
