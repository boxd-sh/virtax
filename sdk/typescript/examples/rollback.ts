import type { Client, Device, OciMachine, OciPoint } from "@virtax/sdk";

export async function rollback(client: Client, current: OciMachine, point: OciPoint): Promise<OciMachine> {
  const { device } = client.machine;
  const to = await client.waitForReady(point);

  const from = await client.image.point(to);
  const devices: Device[] = [];
  for (const existing of to.shape.devices) {
    if (existing.name === "boot") continue;
    if (existing.kind === "block") {
      devices.push(device.block({ ...existing, disk: await client.disk.copy(to.disks[existing.name]!) }));
    } else {
      devices.push(device.net({ name: existing.name, network: existing.network }));
    }
  }

  await client.machine.stop(current);
  await client.machine.remove(current);

  return client.machine.create({ name: current.name, labels: current.labels, tags: current.tags, from, devices });
}
