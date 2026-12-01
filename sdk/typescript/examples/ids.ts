import { id, type Client, type MachineId } from "@virtax/sdk";

export async function byId(client: Client): Promise<void> {
  await client.machine.get("mch_8f3k2");
  await client.disk.copy("dsk_a91xz");

  await client.node.drain("worker-1");

  const saved: MachineId = id.machine(readSetting("MACHINE"));
  await client.machine.hibernate(saved);

  // @ts-expect-error
  await client.machine.get("dsk_a91xz");
}

function readSetting(name: string): string {
  return process.env[name] ?? "";
}
