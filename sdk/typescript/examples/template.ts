import { GiB, type Client, type Machine, type Network, type OciMachine, type OciPoint } from "virtax";
import { arrived } from "./arrived.js";

export async function makeTemplate(client: Client, image: string, network: Network): Promise<OciPoint> {
  const { device } = client.machine;

  // A machine is captured once it runs, and removed once it has stopped: on its way, it refuses both.
  const first = arrived<OciMachine>(
    await client.machine.create(
      {
        name: "template source",
        cpus: 2,
        memory: GiB(2),
        from: await client.image.oci(image),
        devices: [device.net({ name: "main", network })],
      },
      { wait: true },
    ),
  );

  const point = await client.machine.capture(first, { name: `template of ${image}` }, { wait: true });

  arrived(await client.machine.stop(first, { wait: true }));
  await client.machine.remove(first);
  return point;
}

export async function fromTemplate(client: Client, template: OciPoint, name: string, network: Network): Promise<OciMachine> {
  const { device } = client.machine;
  return arrived<OciMachine>(
    await client.machine.create({ name, from: await client.image.point(template), devices: [device.net({ name: "main", network })] }, { wait: true }),
  );
}

export async function bake(client: Client, machine: Machine, network: Network): Promise<OciMachine> {
  const { device } = client.machine;
  const root = await client.machine.block(machine, "boot");
  return arrived<OciMachine>(
    await client.machine.create(
      {
        name: "from the baked root",
        cpus: 2,
        memory: GiB(2),
        from: await client.image.oci(await client.disk.copy(root.disk)),
        devices: [device.net({ name: "main", network })],
      },
      { wait: true },
    ),
  );
}
