import { failed, type Client, type Machine } from "@virtax/sdk";

export async function sleepAndWake(client: Client, machine: Machine): Promise<Machine> {
  await client.machine.hibernate(machine);

  const point = await client.machine.capture(machine, { name: "taken while asleep" });
  void point;

  try {
    return await client.machine.wake(machine);
  } catch (error) {
    if (failed(error, "exhausted")) {
    }
    throw error;
  }
}
