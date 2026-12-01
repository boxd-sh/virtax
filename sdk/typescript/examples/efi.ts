import { GiB, type Client, type EfiMachine, type Network } from "@virtax/sdk";

export async function windows(client: Client, network: Network): Promise<EfiMachine> {
  const { device } = client.machine;

  const machine = await client.machine.create({
    name: "windows server",
    cpus: 4,
    memory: GiB(16),
    from: await client.image.efi({ url: "https://images.example.com/windows-2025.raw" }),
    devices: [device.net({ name: "main", network })],
  });

  const serial = await client.machine.console(machine);
  await serial.close();
  await client.machine.addMemory(machine, GiB(8));

  // @ts-expect-error
  await client.machine.exec(machine, ["whoami"]);

  await client.machine.create({
    name: "no",
    cpus: 1,
    memory: GiB(1),
    // @ts-expect-error
    from: await client.image.efi({ url: "https://images.example.com/windows-2025.raw" }),
    command: ["cmd.exe"],
  });

  return machine;
}
