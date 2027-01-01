import { GiB, VirtaxError, id, type Client, type MachineId, type Network, type Ref } from "virtax";
import { arrived } from "./arrived.js";

export async function byId(client: Client, network: Ref<Network>): Promise<string> {
  const disk = await client.disk.create({ name: "kept by id", size: GiB(1) });
  const machine = arrived(
    await client.machine.create(
      {
        name: "kept by id",
        from: await client.image.oci("docker.io/library/nginx:1.29"),
        devices: [client.machine.device.net({ name: "main", network })],
      },
      { wait: true },
    ),
  );

  await client.machine.get(machine.id);
  await client.disk.copy(disk.id);

  const typed: string = machine.id;
  const saved: MachineId = id.machine(typed);
  await client.machine.hibernate(saved);

  try {
    // @ts-expect-error
    await client.machine.get(disk.id);
    return "found";
  } catch (error) {
    if (error instanceof VirtaxError) return error.failure.code;
    throw error;
  }
}
