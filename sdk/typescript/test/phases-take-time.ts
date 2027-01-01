import { control, Failed, type Control } from "../src/testing/index.js";

type W = Record<string, any>;

const wrongPhase = "the machine cannot do this in the phase it is in";

/**
 * The fake control with a start and a stop that take `ms`, as a real machine's do: a machine made, or asked to start,
 * is stopped and on its way to running until then, and one asked to stop is on its way to stopped. On its way, a start
 * is refused with wrong-phase, naming the phase it is in and the one it is on its way to, and a call the fake takes
 * only in another phase is refused as there. A stop is taken at any time and calls off what it was on its way to. So an
 * example that makes its next call before the machine has arrived is refused, as by a real cluster.
 */
export async function phasesTakingTime(ms: number): Promise<Control> {
  let state: W | undefined;
  const arriving = new Map<string, ReturnType<typeof setTimeout>>();

  // As the fake records what happens: the event, numbered, to each that follows the events.
  const happen = (event: W) => {
    const full = { at: state!["events"].length + 1, time: { seconds: Math.floor(Date.now() / 1000), nanos: 0 }, ...event };
    state!["events"].push(full);
    for (const listener of state!["listeners"]) listener(full);
  };
  const machine = (id: string): W => {
    const found = state!["machines"].get(id);
    if (!found) throw new Failed("missing", "no such machine", { machine: id });
    return found;
  };
  const arrive = (m: W, phase: string) => {
    clearTimeout(arriving.get(m["id"]));
    arriving.delete(m["id"]);
    if (m["phase"] !== phase) happen({ machine_phase: { machine: m["id"], from: m["phase"], to: phase } });
    m["phase"] = phase;
    m["wanted"] = phase;
  };
  const toward = (m: W, phase: string): W => {
    if (m["phase"] === phase) {
      arrive(m, phase);
      return { machine: m["id"], wanted: phase };
    }
    clearTimeout(arriving.get(m["id"]));
    m["wanted"] = phase;
    arriving.set(
      m["id"],
      setTimeout(() => {
        if (state!["machines"].get(m["id"]) === m && m["wanted"] === phase) arrive(m, phase);
      }, ms),
    );
    return { machine: m["id"], wanted: phase };
  };

  const cluster = await control({
    handlers: {
      "Machine.Start": (call: W) => {
        const m = machine(call.request["machine"]);
        if (m["wanted"] !== m["phase"]) throw new Failed("conflict", wrongPhase, { phase: m["phase"], toward: m["wanted"] });
        if (m["phase"] !== "PHASE_STOPPED") throw new Failed("conflict", wrongPhase, { phase: m["phase"] });
        return toward(m, "PHASE_RUNNING");
      },
      "Machine.Stop": (call: W) => toward(machine(call.request["machine"]), "PHASE_STOPPED"),
    },
  });
  state = cluster.state;
  // A machine is made stopped, and on its way to running: told as it is made, before the call that made it answers.
  state["listeners"].add((event: W) => {
    const made = event["machine_created"]?.["machine"];
    if (made === undefined) return;
    const m = machine(made);
    m["phase"] = "PHASE_STOPPED";
    toward(m, "PHASE_RUNNING");
  });
  return {
    ...cluster,
    async close() {
      for (const timer of arriving.values()) clearTimeout(timer);
      await cluster.close();
    },
  };
}
