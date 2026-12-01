import { GiB, type Client, type NodeName } from "@virtax/sdk";

export async function operate(client: Client, worker: NodeName): Promise<void> {
  for (const node of await client.node.list({ kind: "worker" })) {
    console.log(node.name, node.membership, node.usage?.machines, node.usage?.memory);
  }
  console.log("leader:", (await client.cluster.leader()).name);

  const [machine] = await client.node.machines(worker);
  if (!machine) return;

  await client.machine.addCpu(machine, 4);
  await client.machine.addMemory(machine, GiB(8));
  const scratch = await client.disk.create({ name: "scratch", size: GiB(50) });
  await client.machine.addDevice(machine, client.machine.device.block({ name: "scratch", disk: scratch, mountAt: "/scratch" }));
  await client.machine.removeDevice(machine, "scratch");

  const moved = client.machine.move(machine, { heldStillAtMost: 50 });
  for await (const progress of client.machine.moving(machine)) {
    console.log(progress.step, progress.remaining, progress.heldStill);
    if (progress.step === "done" || progress.step === "failed") break;
  }
  console.log("now on", (await moved).on);

  await client.node.drain(worker);
  await client.node.leave(worker);

  for await (const event of client.events.watch({ after: 0 })) {
    console.log(event.at, event.what);
    if (event.what === "node-left" && event.node === worker) break;
  }
}
