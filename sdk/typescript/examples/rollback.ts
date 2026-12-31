import type { Client, Device, OciMachine, OciPoint } from "virtax";
import { arrived } from "./arrived.js";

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
      // A net's egress is not taken over from the point: everything, unless it is given again.
      devices.push(device.net({ name: existing.name, network: existing.network, ...(existing.egress !== undefined ? { egress: existing.egress } : {}) }));
    }
  }

  // A machine is removed once it has stopped: while it stops, it refuses to be removed.
  arrived(await client.machine.stop(current, { wait: true }));
  await client.machine.remove(current);

  return arrived<OciMachine>(await client.machine.create({ name: current.name, labels: current.labels, tags: current.tags, from, devices }, { wait: true }));
}
