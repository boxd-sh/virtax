import { GiB, type Client, type Machine, type Network, type OciMachine, type OciPoint } from "@virtax/sdk";

export async function makeTemplate(client: Client, image: string, network: Network): Promise<OciPoint> {
  const { device } = client.machine;

  const first = await client.machine.create({
    name: "template source",
    cpus: 2,
    memory: GiB(2),
    from: await client.image.oci(image),
    devices: [device.net({ name: "main", network })],
  });

  const point = await client.machine.capture(first, { name: `template of ${image}` });
  await client.waitForReady(point);

  await client.machine.stop(first);
  await client.machine.remove(first);
  return point;
}

export async function fromTemplate(client: Client, template: OciPoint, name: string, network: Network): Promise<OciMachine> {
  const { device } = client.machine;
  return client.machine.create({ name, from: await client.image.point(template), devices: [device.net({ name: "main", network })] });
}

export async function bake(client: Client, machine: Machine, network: Network): Promise<OciMachine> {
  const { device } = client.machine;
  const root = await client.machine.block(machine, "boot");
  return client.machine.create({
    name: "from the baked root",
    cpus: 2,
    memory: GiB(2),
    from: await client.image.oci(await client.disk.copy(root.disk)),
    devices: [device.net({ name: "main", network })],
  });
}
