import { failed, type Client, type Machine } from "@virtax/sdk";

export async function sleepAndWake(client: Client, machine: Machine): Promise<Machine> {
  const slept = await client.machine.hibernate(machine, { wait: true });
  if ("calledOff" in slept) console.log(`it runs on: ${slept.why}`);

  const point = await client.machine.capture(machine, { name: "taken while asleep" });
  void point;

  try {
    const woken = await client.machine.wake(machine, { wait: true, signal: AbortSignal.timeout(300_000) });
    if ("arrived" in woken) return woken.arrived;
    return "calledOff" in woken ? woken.calledOff : woken.overtaken;
  } catch (error) {
    if (failed(error, "exhausted")) {
    }
    throw error;
  }
}
