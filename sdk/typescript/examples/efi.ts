import { GiB, type Client, type EfiMachine, type Network } from "virtax";
import { arrived } from "./arrived.js";

export async function windows(client: Client, network: Network): Promise<EfiMachine> {
  const { device } = client.machine;

  // Its console and its memory are reached once it runs.
  const machine = arrived<EfiMachine>(
    await client.machine.create(
      {
        name: "windows server",
        cpus: 4,
        memory: GiB(16),
        from: await client.image.efi({ url: "https://images.example.com/windows-2025.raw" }),
        devices: [device.net({ name: "main", network })],
      },
      { wait: true },
    ),
  );

  const serial = await client.machine.console(machine);
  await serial.close();
  await client.machine.addMemory(machine, GiB(8));

  // @ts-expect-error
  await client.machine.exec(machine, ["whoami"]);

  await client.machine.create({
    name: "no",
    // @ts-expect-error
    from: await client.image.efi({ url: "https://images.example.com/windows-2025.raw" }),
    command: ["cmd.exe"],
  });

  return machine;
}
