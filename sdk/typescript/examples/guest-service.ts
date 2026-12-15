import { serveGuestService, type Client, type GuestServiceContract, type OciMachine } from "virtax";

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

export const snapshot = async (): Promise<Uint8Array> => new TextEncoder().encode(JSON.stringify({ at: new Date().toISOString(), uptime: process.uptime() }));

if (import.meta.main) {
  const served = await serveGuestService(agent, { methods: { "/metrics.v1.Metrics/Snapshot": snapshot } });
  console.log(`metrics serves on ${served.socket}`);
}
