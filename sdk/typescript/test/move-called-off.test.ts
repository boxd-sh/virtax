import { afterEach, expect, test } from "bun:test";
import { connect, type Client } from "virtax";
import { fake, type Fake } from "../src/testing/fake.js";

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

test("a waited move called off at its bound ends with the worker's words, even when only a change tells of it", async () => {
  let gets = 0;
  server = await fake({
    "Machine.Move": () => placed({ moving: "worker-1" }),
    "Machine.Get": () => (++gets === 1 ? placed({ moving: "worker-1" }) : placed({ called_off: { doing: "DOING_MOVE", why, at: { seconds: 1_798_761_600, nanos: 0 } } })),
    "Cluster.Events": async (call: { write(event: unknown): void }) => {
      while (gets === 0) await Bun.sleep(5);
      call.write({ at: 7, time: { seconds: 10, nanos: 0 }, changed: { of: "OF_MACHINE", id: "mch_m1", gone: false } });
      await new Promise(() => {});
    },
  });
  client = await connect({ endpoint: "api.virtax.example" });
  const arrival = await client.machine.move("mch_m1", { to: "worker-1", heldStillAtMost: 50, wait: true });
  expect("calledOff" in arrival).toBe(true);
  if (!("calledOff" in arrival)) return;
  expect(arrival.doing).toBe("move");
  expect(arrival.why).toBe(why);
  expect(arrival.calledOff.on).toBe("worker-0");
  expect(gets).toBeGreaterThanOrEqual(2);
});

for (const broughtBack of [true, false]) {
  test(`a waited move arriving after the switch ${broughtBack ? "and brought back ends in its call-off" : "lands once it no longer arrives"}`, async () => {
    let gets = 0;
    const arriving = placed({ on: "worker-1", arriving: { from: "worker-0" } });
    const after = broughtBack ? placed({ called_off: { doing: "DOING_MOVE", why, at: { seconds: 1_798_761_600, nanos: 0 } } }) : placed({ on: "worker-1" });
    server = await fake({
      "Machine.Move": () => placed({ moving: "worker-1" }),
      "Machine.Get": () => {
        gets += 1;
        if (gets === 1) return placed({ moving: "worker-1" });
        return gets === 2 ? arriving : after;
      },
      "Cluster.Events": async (call: { write(event: unknown): void }) => {
        while (gets === 0) await Bun.sleep(5);
        call.write({ at: 7, time: { seconds: 10, nanos: 0 }, machine_moved: { machine: "mch_m1", from: "worker-0", to: "worker-1" } });
        while (gets < 2) await Bun.sleep(5);
        call.write({ at: 8, time: { seconds: 11, nanos: 0 }, changed: { of: "OF_MACHINE", id: "mch_m1", gone: false } });
        await new Promise(() => {});
      },
    });
    client = await connect({ endpoint: "api.virtax.example" });
    const arrival = await client.machine.move("mch_m1", { to: "worker-1", wait: true });
    expect(gets).toBeGreaterThanOrEqual(3);
    if (broughtBack) {
      expect("calledOff" in arrival).toBe(true);
      if (!("calledOff" in arrival)) return;
      expect(arrival.why).toBe(why);
      expect(arrival.calledOff.on).toBe("worker-0");
    } else {
      expect("arrived" in arrival).toBe(true);
      if (!("arrived" in arrival)) return;
      expect(arrival.arrived.on).toBe("worker-1");
    }
  });
}

test("a waited move back on its source with nothing recorded reads again until the switch was seen, then ends as undone", async () => {
  let gets = 0;
  let switchSent = false;
  server = await fake({
    "Machine.Move": () => placed({ moving: "worker-1" }),
    "Machine.Get": () => (++gets === 1 ? placed({ moving: "worker-1" }) : placed()),
    "Cluster.Events": async (call: { write(event: unknown): void }) => {
      while (gets === 0) await Bun.sleep(5);
      call.write({ at: 7, time: { seconds: 10, nanos: 0 }, changed: { of: "OF_MACHINE", id: "mch_m1", gone: false } });
      while (gets < 2) await Bun.sleep(5);
      await Bun.sleep(100);
      switchSent = true;
      call.write({ at: 8, time: { seconds: 11, nanos: 0 }, machine_moved: { machine: "mch_m1", from: "worker-0", to: "worker-1" } });
      await new Promise(() => {});
    },
  });
  client = await connect({ endpoint: "api.virtax.example" });
  const arrival = await client.machine.move("mch_m1", { to: "worker-1", wait: true });
  expect(switchSent).toBe(true);
  expect(gets).toBe(3);
  expect("calledOff" in arrival).toBe(true);
  if (!("calledOff" in arrival)) return;
  expect(arrival.doing).toBe("move");
  expect(arrival.why).toBe("the move was undone: the machine is on worker-0 again");
});

test("a waited move seen arriving, then back on its source with nothing recorded, ends as undone", async () => {
  const { arrival } = await afterTheMove([placed({ on: "worker-1", arriving: { from: "worker-0" } }), placed()]);
  expect("calledOff" in arrival).toBe(true);
  if (!("calledOff" in arrival)) return;
  expect(arrival.why).toBe("the move was undone: the machine is on worker-0 again");
});

test("a waited move taken on from where it went before a read saw it there has arrived", async () => {
  let gets = 0;
  server = await fake({
    "Machine.Move": () => placed({ moving: "worker-1" }),
    "Machine.Get": () => (++gets === 1 ? placed({ moving: "worker-1" }) : placed({ on: "worker-2", arriving: { from: "worker-1" } })),
    "Cluster.Events": async (call: { write(event: unknown): void }) => {
      while (gets === 0) await Bun.sleep(5);
      call.write({ at: 7, time: { seconds: 10, nanos: 0 }, changed: { of: "OF_MACHINE", id: "mch_m1", gone: false } });
      await new Promise(() => {});
    },
  });
  client = await connect({ endpoint: "api.virtax.example" });
  const arrival = await client.machine.move("mch_m1", { to: "worker-1", wait: true });
  expect("arrived" in arrival).toBe(true);
  expect(gets).toBe(2);
});

/** The wait's answer when reads after the move show these records, one event after each: the wait is about one move, landed whatever is asked afterwards. */
async function afterTheMove(records: Record<string, unknown>[]) {
  let gets = 0;
  server = await fake({
    "Machine.Move": () => placed({ moving: "worker-1" }),
    "Machine.Get": () => {
      gets += 1;
      return gets === 1 ? placed({ moving: "worker-1" }) : records[Math.min(gets - 2, records.length - 1)];
    },
    "Cluster.Events": async (call: { write(event: unknown): void }) => {
      for (let seen = 1; ; seen++) {
        while (gets < seen) await Bun.sleep(5);
        call.write({ at: seen, time: { seconds: 10 + seen, nanos: 0 }, changed: { of: "OF_MACHINE", id: "mch_m1", gone: false } });
      }
    },
  });
  client = await connect({ endpoint: "api.virtax.example" });
  const arrival = await client.machine.move("mch_m1", { to: "worker-1", wait: true });
  return { arrival, gets };
}

const offRecorded = { called_off: { doing: "DOING_MOVE", why, at: { seconds: 1_798_761_600, nanos: 0 } } };

test("a waited move on the worker it went to has landed though a second move is under way", async () => {
  const { arrival } = await afterTheMove([placed({ on: "worker-1", moving: "worker-2" })]);
  expect("arrived" in arrival).toBe(true);
});

test("a waited move on the worker it went to has landed though a call-off is recorded", async () => {
  const { arrival } = await afterTheMove([placed({ on: "worker-1", ...offRecorded })]);
  expect("arrived" in arrival).toBe(true);
});

test("a waited move still arriving with a call-off recorded reads again, and ends in the call-off once brought back", async () => {
  const { arrival, gets } = await afterTheMove([placed({ on: "worker-1", arriving: { from: "worker-0" }, ...offRecorded }), placed({ on: "worker-0", ...offRecorded })]);
  expect(gets).toBeGreaterThanOrEqual(3);
  expect("calledOff" in arrival).toBe(true);
  if (!("calledOff" in arrival)) return;
  expect(arrival.why).toBe(why);
  expect(arrival.calledOff.on).toBe("worker-0");
});

test("a waited move found on a third worker with nothing under way ends as overtaken", async () => {
  const { arrival } = await afterTheMove([placed({ on: "worker-2" })]);
  expect("overtaken" in arrival).toBe(true);
  if (!("overtaken" in arrival)) return;
  expect(arrival.overtaken.on).toBe("worker-2");
});

/** A waited move whose reads answer these records in turn, from the first read after the move's answer, with one event after each read: a change,
 * or the event that the machine moved to worker-1 where `moved` says so. */
async function readsInTurn(records: Record<string, unknown>[], moved: (read: number) => boolean = () => false) {
  let gets = 0;
  server = await fake({
    "Machine.Move": () => placed({ moving: "worker-1" }),
    "Machine.Get": () => records[Math.min(gets++, records.length - 1)],
    "Cluster.Events": async (call: { write(event: unknown): void }) => {
      for (let seen = 1; ; seen++) {
        while (gets < seen) await Bun.sleep(5);
        const what = moved(seen) ? { machine_moved: { machine: "mch_m1", from: "worker-0", to: "worker-1" } } : { changed: { of: "OF_MACHINE", id: "mch_m1", gone: false } };
        call.write({ at: seen, time: { seconds: 10 + seen, nanos: 0 }, ...what });
      }
    },
  });
  client = await connect({ endpoint: "api.virtax.example" });
  const arrival = await client.machine.move("mch_m1", { to: "worker-1", wait: true });
  return { arrival, gets };
}

test("a record arriving from an earlier move is no switch of this one: the wait reads on until this move's switch", async () => {
  const { arrival, gets } = await readsInTurn([placed({ moving: "worker-1" }), placed({ arriving: { from: "worker-9" } }), placed(), placed()], (read) => read === 3);
  expect(gets).toBe(4);
  expect("calledOff" in arrival).toBe(true);
  if (!("calledOff" in arrival)) return;
  expect(arrival.why).toBe("the move was undone: the machine is on worker-0 again");
});

test("the call-off of the move before, read from behind this move's agreement, ends nothing", async () => {
  const before = { called_off: { doing: "DOING_MOVE", why: "the move before", at: { seconds: 1_798_761_000, nanos: 0 } } };
  const { arrival, gets } = await readsInTurn([placed(before), placed({ moving: "worker-1" }), placed({ called_off: { doing: "DOING_MOVE", why, at: { seconds: 1_798_761_600, nanos: 0 } } })]);
  expect(gets).toBe(3);
  expect("calledOff" in arrival).toBe(true);
  if (!("calledOff" in arrival)) return;
  expect(arrival.why).toBe(why);
});

test("a waited move is asked only once its stream has started, and a call-off before its first read still ends it", async () => {
  let calledOff = false;
  let following: { write(event: unknown): void } | undefined;
  const events = Object.assign(
    async (call: { write(event: unknown): void }) => {
      following = call;
      await new Promise(() => {});
    },
    { startsLate: 600 },
  );
  server = await fake({
    // The move is called off before it is answered: the wait's first read already shows the call-off, which it cannot
    // tell from the one before it; only the call-off's event, told to a stream started before the move, ends it.
    "Machine.Move": () => {
      calledOff = true;
      following?.write({ at: 7, time: { seconds: 10, nanos: 0 }, machine_called_off: { machine: "mch_m1", doing: "DOING_MOVE", why } });
      return placed({ moving: "worker-1" });
    },
    "Machine.Get": () => (calledOff ? placed({ called_off: { doing: "DOING_MOVE", why, at: { seconds: 1_798_761_600, nanos: 0 } } }) : placed()),
    "Cluster.Events": events,
  });
  client = await connect({ endpoint: "api.virtax.example" });
  const waited = client.machine.move("mch_m1", { to: "worker-1", wait: true });
  const arrival = await Promise.race([waited, Bun.sleep(5_000).then(() => "still waiting" as const)]);
  expect(arrival).not.toBe("still waiting");
  if (arrival === "still waiting" || !("calledOff" in arrival)) throw new Error(JSON.stringify(arrival));
  expect(arrival.doing).toBe("move");
  expect(arrival.why).toBe(why);
  const order = server.calls.map((call) => call.method).filter((method) => method === "Cluster.Events" || method === "Machine.Move");
  expect(order).toEqual(["Cluster.Events", "Machine.Move"]);
});
