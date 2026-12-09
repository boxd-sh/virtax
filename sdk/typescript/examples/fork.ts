import type { Client, Device, Machine, Network, OciMachine } from "@virtax/sdk";

export async function fork(client: Client, source: OciMachine, network: Network): Promise<OciMachine> {
  const { device } = client.machine;

  const point = await client.waitForReady(await client.machine.capture(source, { name: `fork of ${source.name}` }));

  return client.machine.create({
    name: `fork of ${source.name}`,
    from: await client.image.point(point),
    devices: [device.net({ name: "main", network })],
  });
}

export async function forkAll(client: Client, source: OciMachine, network: Network): Promise<OciMachine> {
  const { device } = client.machine;
  const point = await client.waitForReady(await client.machine.capture(source));

  const boot = await client.disk.copy(point.disks["boot"]!, { name: "fork root" });

  const devices: Device[] = [];
  for (const existing of source.shape.devices) {
    if (existing.name === "boot") continue;
    if (existing.kind === "block") {
      devices.push(device.block({ ...existing, disk: await client.disk.copy(point.disks[existing.name]!) }));
    } else {
      devices.push(device.net({ name: existing.name, network }));
    }
  }

  return client.machine.create({ name: `fork of ${source.name}`, from: await client.image.point(point, { disk: boot }), devices });
}

export async function bootACopy(client: Client, source: Machine, network: Network): Promise<OciMachine> {
  const { device } = client.machine;
  const root = await client.machine.block(source, "boot");
  return client.machine.create({
    name: `cold copy of ${source.name}`,
    cpus: source.cpus,
    memory: source.memory,
    from: await client.image.oci(await client.disk.copy(root.disk)),
    devices: [device.net({ name: "main", network })],
  });
}
