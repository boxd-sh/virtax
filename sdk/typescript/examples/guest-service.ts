import type { Client, GuestServiceContract, OciMachine } from "@virtax/sdk";

export async function withMetrics(client: Client, machine: OciMachine): Promise<void> {
  console.log(await client.guestService.get("metrics"));

  await client.machine.addService(machine, { service: "metrics", config: { interval: "10s" } });
  await client.machine.configureService(machine, "metrics", { interval: "1s" });

  const channel = client.machine.service(machine, "metrics");
  const answer = await channel.unary("/metrics.v1.Metrics/Snapshot", new Uint8Array());
  console.log(answer.byteLength);
}

export const agent: GuestServiceContract = {
  async init({ config, why }) {
    console.log("configured", why, config);
  },
  async hook({ moment }) {
    if (moment === "after-start-from-point") console.log("we are a new machine now: drop what was cached");
  },
};
