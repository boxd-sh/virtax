import type { Client, Device, Machine, NetState, Network, OciMachine } from "virtax";
import { arrived } from "./arrived.js";

export async function fork(client: Client, source: OciMachine, network: Network): Promise<OciMachine> {
  const { device } = client.machine;

  const point = await client.machine.capture(source, { name: `fork of ${source.name}` });
  // A net's egress is not taken over from the point: everything, unless it is given again.
  const main = source.devices.find((existing): existing is NetState => existing.kind === "net" && existing.name === "main");
  const egress = main?.egress;

  return arrived<OciMachine>(
    await client.machine.create(
      {
        name: `fork of ${source.name}`,
        from: await client.image.point(point),
        devices: [device.net({ name: "main", network, ...(egress !== undefined ? { egress } : {}) })],
      },
      { wait: true },
    ),
  );
}

export async function forkAll(client: Client, source: OciMachine, network: Network): Promise<OciMachine> {
  const { device } = client.machine;
  const point = await client.machine.capture(source, {}, { wait: true });

  const boot = await client.disk.copy(point.disks["boot"]!, { name: "fork root" });

  const devices: Device[] = [];
  for (const existing of source.shape.devices) {
    if (existing.name === "boot") continue;
    if (existing.kind === "block") {
      devices.push(device.block({ ...existing, disk: await client.disk.copy(point.disks[existing.name]!) }));
    } else {
      // A net's egress is not taken over from the point: everything, unless it is given again.
      devices.push(device.net({ name: existing.name, network, ...(existing.egress !== undefined ? { egress: existing.egress } : {}) }));
    }
  }

  return arrived<OciMachine>(await client.machine.create({ name: `fork of ${source.name}`, from: await client.image.point(point, { disk: boot }), devices }, { wait: true }));
}

export async function bootACopy(client: Client, source: Machine, network: Network): Promise<OciMachine> {
  const { device } = client.machine;
  const root = await client.machine.block(source, "boot");
  return arrived<OciMachine>(
    await client.machine.create(
      {
        name: `cold copy of ${source.name}`,
        cpus: source.cpus,
        memory: source.memory,
        from: await client.image.oci(await client.disk.copy(root.disk)),
        devices: [device.net({ name: "main", network })],
      },
      { wait: true },
    ),
  );
}
