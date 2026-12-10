import { afterEach, expect, test } from "bun:test";
import { connect, failed, GiB, type Client, type OciMachine } from "@virtax/sdk";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control;
let client: Client;

afterEach(async () => {
  await client.close();
  await cluster.close();
});

async function running(): Promise<OciMachine> {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const network = await client.network.create({});
  return client.machine.create({ cpus: 1, memory: GiB(1), from: await client.image.oci("docker.io/library/alpine:3"), devices: [client.machine.device.net({ network })] });
}

const settled = <T>(promise: Promise<T>) => Promise.race([promise.then(() => "ended", () => "ended"), new Promise((later) => setTimeout(() => later("waiting"), 200))]);

test("until waits for the phase however the machine is wanted, and asks nothing of it", async () => {
  const machine = await running();
  const stopped = client.machine.until(machine, "stopped");
  expect(await settled(stopped)).toBe("waiting");
  const asked = cluster.server.calls.map((call) => call.method).filter((method) => method !== "Machine.Get" && method !== "Cluster.Events");
  await client.machine.stop(machine);
  const now = await stopped;
  expect(now.phase).toBe("stopped");
  expect(asked.filter((method) => method === "Machine.Stop")).toEqual([]);
});

test("a machine removed while it is waited for ends the wait with no-such-machine", async () => {
  const machine = await running();
  await client.machine.stop(machine, { wait: true });
  const back = client.machine.until(machine, "running");
  expect(await settled(back)).toBe("waiting");
  await client.machine.remove(machine);
  const error = await back.catch((caught: unknown) => caught);
  expect(failed(error, "missing")).toBe(true);
  expect((error as { failure: { code: string } }).failure.code).toBe("no-such-machine");
});
