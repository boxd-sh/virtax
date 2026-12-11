import { afterEach, expect, test } from "bun:test";
import { connect, type Arrival, type Client, type Machine } from "@virtax/sdk";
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

async function aMachine(handlers: Parameters<typeof control>[0] = {}): Promise<Machine> {
  cluster = await control(handlers);
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const network = await client.network.create({});
  return client.machine.create({
    cpus: 1,
    memory: 1024 ** 3,
    from: await client.image.oci("docker.io/library/alpine:3"),
    devices: [client.machine.device.net({ name: "main", network })],
  });
}

function methods(): string[] {
  return cluster!.server.calls.map((call) => call.method).filter((method) => method.startsWith("Machine.") || method === "Cluster.Events");
}

function arrived(arrival: Arrival): Machine {
  if (!("arrived" in arrival)) throw new Error(`not arrived: ${JSON.stringify(Object.keys(arrival))}`);
  return arrival.arrived;
}

test("a call that is waited on follows the events from before it asks and answers once the machine is there", async () => {
  const machine = await aMachine();
  const stopped = arrived(await client!.machine.stop(machine, { force: true, wait: true }));
  expect(stopped.phase).toBe("stopped");
  cluster!.server.calls.length = 0;
  const running = arrived(await client!.machine.start(machine, { wait: true }));
  expect(running.phase).toBe("running");
  expect(methods().slice(0, 2)).toEqual(["Cluster.Events", "Machine.Start"]);
  expect(arrived(await client!.machine.pause(machine, { wait: true })).phase).toBe("paused");
  expect(arrived(await client!.machine.resume(machine, { wait: true })).phase).toBe("running");
  expect(arrived(await client!.machine.hibernate(machine, { wait: true })).phase).toBe("hibernated");
  expect(arrived(await client!.machine.wake(machine, { wait: true })).phase).toBe("running");
  expect(arrived(await client!.machine.restart(machine, { wait: true })).phase).toBe("running");
  expect(arrived(await client!.machine.move(machine, { to: "worker-2", wait: true })).on).toBe("worker-2");
  for (let i = 0; i < 100 && cluster!.state.listeners.size > 0; i++) await new Promise((resolve) => setTimeout(resolve, 2));
  expect(cluster!.state.listeners.size).toBe(0);
});

test("a machine that is made and waited on is answered once it runs", async () => {
  await aMachine();
  const network = await client!.network.create({});
  cluster!.server.calls.length = 0;
  const made = arrived(
    await client!.machine.create(
      { cpus: 1, memory: 1024 ** 3, from: await client!.image.oci("docker.io/library/alpine:3"), devices: [client!.machine.device.net({ network })] },
      { wait: true },
    ),
  );
  expect(made.phase).toBe("running");
  const asked = methods();
  expect(asked.indexOf("Cluster.Events")).toBeLessThan(asked.indexOf("Machine.Create"));
});

test("a hibernation that is called off is an answer with the cluster's words, not a failure", async () => {
  const machine = await aMachine({
    handlers: {
      "Machine.Hibernate": ({ request }) => {
        const m = cluster!.state.machines.get(request["machine"]);
        m["called_off"] = { doing: "DOING_HIBERNATION", why: "the pool has no room for its memory", at: { seconds: 1_798_761_600, nanos: 0 } };
        setTimeout(() => happen(cluster!.state, { machine_called_off: { machine: m["id"], doing: "DOING_HIBERNATION", why: "the pool has no room for its memory" } }), 20);
        return { machine: m["id"], wanted: "PHASE_HIBERNATED" };
      },
    },
  });
  const arrival = await client!.machine.hibernate(machine, { wait: true });
  expect("calledOff" in arrival).toBe(true);
  if (!("calledOff" in arrival)) return;
  expect(arrival.doing).toBe("hibernation");
  expect(arrival.why).toBe("the pool has no room for its memory");
  expect(arrival.calledOff.phase).toBe("running");
});

test("a wait ends when someone asks for something else of the machine meanwhile", async () => {
  const machine = await aMachine({
    handlers: {
      "Machine.Start": ({ request }) => {
        const m = cluster!.state.machines.get(request["machine"]);
        m["wanted"] = "PHASE_RUNNING";
        return { machine: m["id"], wanted: "PHASE_RUNNING" };
      },
    },
  });
  await client!.machine.stop(machine, { force: true, wait: true });
  const waiting = client!.machine.start(machine, { wait: true });
  while (cluster!.state.machines.get(machine.id)["wanted"] !== "PHASE_RUNNING") await new Promise((resolve) => setTimeout(resolve, 1));
  await client!.machine.stop(machine);
  const arrival = await waiting;
  expect("overtaken" in arrival).toBe(true);
  if ("overtaken" in arrival) expect(arrival.overtaken.wanted).toBe("stopped");
});

test("giving a wait up gives up the wait only: what was asked stays asked", async () => {
  const machine = await aMachine({
    handlers: {
      "Machine.Start": ({ request }) => {
        const m = cluster!.state.machines.get(request["machine"]);
        m["wanted"] = "PHASE_RUNNING";
        return { machine: m["id"], wanted: "PHASE_RUNNING" };
      },
    },
  });
  await client!.machine.stop(machine, { force: true, wait: true });
  const stop = new AbortController();
  const starts = () => cluster!.server.calls.filter((call) => call.method === "Machine.Start").length;
  const before = starts();
  void (async () => {
    while (starts() === before) await new Promise((resolve) => setTimeout(resolve, 1));
    stop.abort(new Error("enough"));
  })();
  const given = await client!.machine.start(machine, { wait: true, signal: stop.signal }).catch((error: unknown) => error);
  expect((given as Error).message).toBe("enough");
  expect((await client!.machine.get(machine.id)).wanted).toBe("running");
});

test("a block or a net without a name of its own is given the next free one; addDevice adds what it is given", async () => {
  const machine = await aMachine();
  const one = await client!.disk.create({ size: 1024 ** 3 });
  const two = await client!.disk.create({ size: 1024 ** 3 });
  const network = await client!.network.create({});
  await client!.machine.addBlock(machine, { disk: one, mountAt: "/one" });
  await client!.machine.addBlock(machine, { disk: two });
  const withNet = await client!.machine.addNet(machine, { network });
  expect(withNet.devices.map((device) => device.name)).toEqual(["boot", "main", "block0", "block1", "net0"]);
  cluster!.server.calls.length = 0;
  const three = await client!.disk.create({ size: 1024 ** 3 });
  await client!.machine.addDevice(machine, client!.machine.device.block({ name: "data", disk: three }));
  expect(methods()).toEqual(["Machine.Plug"]);
  const four = await client!.disk.create({ size: 1024 ** 3 });
  const unnamed = await client!.machine.addDevice(machine, client!.machine.device.block({ disk: four }));
  expect(unnamed.devices.map((device) => device.name)).toEqual(["boot", "main", "block0", "block1", "net0", "data", "block2"]);
  const another = await client!.network.create({});
  const net = await client!.machine.addDevice(machine, client!.machine.device.net({ network: another }));
  expect(net.devices.at(-1)?.name).toBe("net1");
});
