import { afterEach, expect, test } from "bun:test";
import { connect, type Client } from "@virtax/sdk";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control | undefined;
let client: Client | undefined;

afterEach(async () => {
  await client?.close();
  await cluster?.close();
});

type W = Record<string, any>;

function happen(state: W, event: W): void {
  const full = { at: state["events"].length + 1, time: { seconds: 1_798_761_600, nanos: 0 }, ...event };
  state["events"].push(full);
  for (const listener of state["listeners"]) listener(full);
}

test("a disk made or copied with { wait: true } is answered once it is ready, through the API's ready", async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const before = cluster.server.calls.length;
  const made = await client.disk.create({ size: 1024 ** 3, name: "data" }, { wait: true });
  expect(made.ready).toBe(true);
  const copy = await client.disk.copy(made, {}, { wait: true });
  expect(copy.ready).toBe(true);
  expect(cluster.server.calls.slice(before).map((call) => call.method)).toEqual(["Disk.Create", "Disk.Ready", "Disk.Copy", "Disk.Ready"]);
  const quick = await client.disk.create({ size: 1024 ** 3 });
  expect(cluster.server.calls.at(-1)?.method).toBe("Disk.Create");
  void quick;
});

test("a watch gives the machine again only when something of it changed", async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const network = await client.network.create({});
  const machine = await client.machine.create({ cpus: 1, memory: 1024 ** 3, name: "web", from: await client.image.oci("docker.io/library/alpine:3"), devices: [client.machine.device.net({ network })] });
  const seen: string[] = [];
  const watching = (async () => {
    for await (const now of client!.machine.watch(machine)) {
      seen.push(now.name ?? "");
      if (seen.length === 2) return;
    }
  })();
  const reads = () => cluster!.server.calls.filter((call) => call.method === "Machine.Get").length;
  while (seen.length === 0) await new Promise((resolve) => setTimeout(resolve, 1));
  const before = reads();
  happen(cluster.state, { changed: { of: "OF_MACHINE", id: machine.id, gone: false } });
  happen(cluster.state, { changed: { of: "OF_MACHINE", id: machine.id, gone: false } });
  while (reads() < before + 1) await new Promise((resolve) => setTimeout(resolve, 1));
  cluster.state.machines.get(machine.id)["name"] = "api";
  happen(cluster.state, { changed: { of: "OF_MACHINE", id: machine.id, gone: false } });
  await watching;
  expect(seen).toEqual(["web", "api"]);
});
