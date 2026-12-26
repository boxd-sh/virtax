import { afterEach, expect, test } from "bun:test";
import { connect, type Client } from "virtax";
import { Failed, fake, type Fake } from "../src/testing/fake.js";

let server: Fake | undefined;
let client: Client | undefined;

afterEach(async () => {
  await client?.close();
  await server?.close();
});

const why = "worker-1 did not take the machine within 0.05 s; it runs on here, and the move can be tried again";

function placed(fields: Record<string, unknown> = {}) {
  return { id: "mch_m1", name: "web", shape: { cpus: 1, memory: 1 << 30, kind: "KIND_OCI", devices: [] }, phase: "PHASE_RUNNING", wanted: "PHASE_RUNNING", on: "worker-0", ...fields };
}

type Call = { request: Record<string, unknown>; write(event: unknown): void };

/**
 * The cluster's events as a control node keeps them, two of one change at position 7: each stream gives those past
 * `after` (all after 0), and the first breaks just after the first event at 7.
 */
function logged(log: Record<string, unknown>[], asked: (unknown | undefined)[], ready: () => boolean = () => true) {
  return async (call: Call) => {
    asked.push(call.request["after"]);
    while (!ready()) await Bun.sleep(5);
    const after = call.request["after"] === undefined || call.request["after"] === null ? undefined : Number(call.request["after"]);
    const first = asked.length === 1;
    for (const event of log) {
      if (after !== undefined && after !== 0 && Number(event["at"]) <= after) continue;
      call.write(event);
      if (first && event["at"] === 7) throw new Failed("unavailable", "the connection broke");
    }
    await new Promise(() => {});
  };
}

const together = [
  { at: 7, time: { seconds: 10, nanos: 0 }, disk_ready: { disk: "dsk_1" } },
  { at: 7, time: { seconds: 10, nanos: 0 }, machine_called_off: { machine: "mch_m1", doing: "DOING_MOVE", why } },
];

test("a waited move whose call-off is told after another event of its change ends in it though the events broke between them", async () => {
  let gets = 0;
  const asked: unknown[] = [];
  server = await fake({
    "Machine.Move": () => placed({ moving: "worker-1" }),
    // A node behind the move's agreement: it shows the call-off, which may be the move's before, and no move.
    "Machine.Get": () => {
      gets += 1;
      return placed({ called_off: { doing: "DOING_MOVE", why, at: { seconds: 1_798_761_600, nanos: 0 } } });
    },
    "Cluster.Events": logged(together, asked, () => gets > 0),
  });
  client = await connect({ endpoint: "api.virtax.example" });
  const waited = client.machine.move("mch_m1", { to: "worker-1", wait: true });
  const arrival = await Promise.race([waited, Bun.sleep(3000).then(() => "still waiting" as const)]);
  expect(arrival).not.toBe("still waiting");
  if (arrival === "still waiting" || !("calledOff" in arrival)) throw new Error(`the move ended as ${JSON.stringify(arrival)}`);
  expect(arrival.doing).toBe("move");
  expect(arrival.why).toBe(why);
  expect(asked.map((after) => (after === undefined || after === null ? undefined : Number(after)))).toEqual([undefined, 6]);
});

test("a watch whose events break inside a change follows them again from the position before the last one it saw", async () => {
  const asked: unknown[] = [];
  let gets = 0;
  server = await fake({
    "Machine.Get": () => {
      gets += 1;
      // Stopped once its events were followed again: what the watch is given then is its read after the break.
      const stopped = asked.length > 1;
      return placed({ phase: stopped ? "PHASE_STOPPED" : "PHASE_RUNNING", wanted: stopped ? "PHASE_STOPPED" : "PHASE_RUNNING" });
    },
    "Cluster.Events": logged(
      [
        { at: 7, time: { seconds: 10, nanos: 0 }, disk_ready: { disk: "dsk_1" } },
        { at: 7, time: { seconds: 10, nanos: 0 }, machine_phase: { machine: "mch_m1", from: "PHASE_RUNNING", to: "PHASE_STOPPED" } },
      ],
      asked,
      () => gets > 0,
    ),
  });
  client = await connect({ endpoint: "api.virtax.example" });
  const phases: string[] = [];
  for await (const machine of client.machine.watch("mch_m1")) {
    phases.push(machine.phase);
    if (machine.phase === "stopped") break;
  }
  expect(phases).toEqual(["running", "stopped"]);
  while (asked.length < 2) await Bun.sleep(5);
  expect(asked.map((after) => (after === undefined || after === null ? undefined : Number(after)))).toEqual([undefined, 6]);
});
