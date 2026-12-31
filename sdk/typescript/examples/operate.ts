import { GiB, VirtaxError, type Client, type Machine, type Network, type NodeName, type Ref } from "virtax";
import { arrived } from "./arrived.js";

export async function operate(
  client: Client,
  worker: NodeName,
  network: Ref<Network>,
  options: { image?: string; leave?: boolean } = {},
): Promise<Machine> {
  for (const node of await client.node.list({ kind: "worker" })) {
    console.log(node.name, node.membership, node.memoryInUse, node.memoryGiven);
  }
  console.log("leader:", (await client.cluster.leader()).name);

  // Moved once it runs, and grown and given a disk once the move has ended: a machine on its way refuses each.
  let machine: Machine = arrived(
    await client.machine.create(
      {
        name: "operated",
        most: { cpus: 5, memory: GiB(9) },
        from: await client.image.oci(options.image ?? "docker.io/library/nginx:1.29"),
        devices: [client.machine.device.net({ name: "main", network })],
      },
      { wait: true },
    ),
  );
  if (machine.on !== worker) machine = arrived(await client.machine.move(machine, { to: worker, wait: true }));

  await client.machine.addCpu(machine, 4);
  await client.machine.addMemory(machine, GiB(8));
  const scratch = await client.disk.create({ name: "scratch", size: GiB(50) });
  await client.machine.addDevice(machine, client.machine.device.block({ name: "scratch", disk: scratch, mountAt: "/scratch" }));
  await client.machine.removeDevice(machine, "scratch");
  await client.disk.remove(scratch);

  await client.machine.move(machine);
  try {
    for await (const progress of client.machine.moving(machine)) console.log(progress.step, progress.from, "to", progress.to, progress.remaining ?? "");
  } catch (error) {
    if (!(error instanceof VirtaxError && error.failure.code === "not-moving")) throw error;
    console.log("already arrived: the move ended before it could be followed");
  }
  console.log("now on", (await client.machine.get(machine.id)).on);

  await client.node.drain(worker, { wait: true });
  if (!options.leave) {
    await client.node.undrain(worker);
    return client.machine.get(machine.id);
  }

  await client.node.leave(worker);
  for await (const event of client.events.watch({ after: 0 })) {
    console.log(event.at, event.what);
    if (event.what === "node-left" && event.node === worker) break;
  }
  return client.machine.get(machine.id);
}
