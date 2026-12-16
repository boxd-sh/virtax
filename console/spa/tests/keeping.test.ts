import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import type { Event } from "../src/api/types/control";
import { about, matches } from "../src/console/about";
import { act, actOnEach, whenAnswered } from "../src/ui/action";

const base = { at: 1, time: "2026-12-01T14:04:04Z" };

const said: [keyof typeof about, Event][] = [
  ["machine", { ...base, what: "machine-created", machine: "mch_1" }],
  ["machine", { ...base, what: "machine-removed", machine: "mch_1" }],
  ["machine", { ...base, what: "machine-phase", machine: "mch_1", from: "stopped", to: "running" }],
  ["machine", { ...base, what: "machine-moved", machine: "mch_1", from: "wrk-0", to: "wrk-1" }],
  ["machine", { ...base, what: "machine-called-off", machine: "mch_1", doing: "hibernation", why: "its worker could not write its memory" }],
  ["machine", { ...base, what: "changed", of: "machine", id: "mch_1" }],
  ["disk", { ...base, what: "disk-created", disk: "dsk_1" }],
  ["disk", { ...base, what: "disk-ready", disk: "dsk_1" }],
  ["disk", { ...base, what: "disk-removed", disk: "dsk_1" }],
  ["disk", { ...base, what: "changed", of: "disk", id: "dsk_1" }],
  ["point", { ...base, what: "point-captured", point: "pnt_1", of: "mch_1" }],
  ["point", { ...base, what: "point-ready", point: "pnt_1", of: "mch_1" }],
  ["point", { ...base, what: "point-failed", point: "pnt_1", of: "mch_1", why: "its machine stopped before all of the point was kept" }],
  ["point", { ...base, what: "point-removed", point: "pnt_1", of: "mch_1" }],
  ["point", { ...base, what: "changed", of: "point", id: "pnt_1" }],
  ["network", { ...base, what: "network-created", network: "net_1" }],
  ["network", { ...base, what: "network-removed", network: "net_1" }],
  ["network", { ...base, what: "changed", of: "network", id: "net_1" }],
  ["node", { ...base, what: "node-joined", node: "wrk-2" }],
  ["node", { ...base, what: "node-left", node: "wrk-2" }],
  ["node", { ...base, what: "node-membership", node: "wrk-2", to: "draining" }],
  ["node", { ...base, what: "node-health", node: "wrk-2", to: "dead" }],
  ["node", { ...base, what: "node-placement", node: "wrk-2", to: "excluded" }],
  ["node", { ...base, what: "leader-elected", node: "ctl-1" }],
  ["node", { ...base, what: "changed", of: "node", id: "wrk-2" }],
  ["port", { ...base, what: "changed", of: "port", id: "prt_1" }],
  ["port", { ...base, what: "changed", of: "port", id: "prt_1", gone: true }],
  ["gateway", { ...base, what: "changed", of: "gateway", id: "gtw_1" }],
  ["host", { ...base, what: "changed", of: "host", id: "hst_1" }],
  ["zone", { ...base, what: "changed", of: "zone", id: "zon_1", gone: true }],
  ["certificate", { ...base, what: "changed", of: "certificate", id: "crt_1" }],
  ["store", { ...base, what: "changed", of: "store", id: "sto_1" }],
  ["store", { ...base, what: "changed", of: "store", id: "sto_1", gone: true }],
  ["credential", { ...base, what: "changed", of: "credential", id: "rcr_1" }],
  ["credential", { ...base, what: "changed", of: "credential", id: "rcr_1", gone: true }],
];

describe("a list asks again when the cluster says something about its kind", () => {
  for (const [kind, event] of said) {
    const what = event.what === "changed" ? `changed ${event.of}${event.gone ? ", gone" : ""}` : event.what;
    test(`${kind} lists hear ${what}`, () => {
      expect(matches(event, about[kind])).toBe(true);
    });
  }

  test("every kind of event the cluster can say is heard by some list", () => {
    const whats: Event["what"][] = [
      "machine-created", "machine-removed", "machine-phase", "machine-moved", "machine-called-off", "disk-created", "disk-ready", "disk-removed",
      "point-captured", "point-ready", "point-removed", "network-created", "network-removed",
      "node-joined", "node-left", "node-membership", "node-health", "node-placement", "leader-elected", "changed",
    ];
    for (const what of whats) expect(said.some(([, event]) => event.what === what)).toBe(true);
    const ofs = ["machine", "disk", "point", "network", "port", "gateway", "host", "zone", "certificate", "store", "credential", "node"];
    for (const of of ofs) expect(said.some(([, event]) => event.what === "changed" && event.of === of)).toBe(true);
  });

  test("a list does not hear what is about another kind", () => {
    expect(matches({ ...base, what: "changed", of: "zone", id: "zon_1" }, about.port)).toBe(false);
    expect(matches({ ...base, what: "disk-ready", disk: "dsk_1" }, about.machine)).toBe(false);
    expect(matches({ ...base, what: "network-created", network: "net_1" }, about.oneNetwork)).toBe(false);
    expect(matches({ ...base, what: "network-removed", network: "net_1" }, about.oneNetwork)).toBe(true);
  });
});

const timed = ["access.", "range.", "issuer.", "hostService.", "guestService.", "cluster.pool", "license.", "usageReports."];
const timedIn: Record<string, string[]> = { "cluster/storage.tsx": ["cluster.nodes"] };

function files(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? files(path) : /\.tsx?$/.test(name) ? [path] : [];
  });
}

function keptCalls(text: string): { asks: string; about: string }[] {
  const found: { asks: string; about: string }[] = [];
  for (let at = text.indexOf("useKept("); at >= 0; at = text.indexOf("useKept(", at + 1)) {
    let depth = 0;
    const args: string[] = [];
    let start = at + "useKept(".length;
    for (let index = start; index < text.length; index++) {
      const one = text[index];
      if ("([{".includes(one)) depth++;
      else if (")]}".includes(one)) {
        if (depth === 0) {
          args.push(text.slice(start, index));
          break;
        }
        depth--;
      } else if (one === "," && depth === 0) {
        args.push(text.slice(start, index));
        start = index + 1;
      }
    }
    if (args.length >= 2) found.push({ asks: args[0], about: args[1].trim() });
  }
  return found;
}

describe("every list and sheet of the page keeps itself current", () => {
  const sources = files(join(import.meta.dir, "../src/console")).filter((path) => !path.endsWith("current.tsx"));
  const calls = sources.flatMap((path) => keptCalls(readFileSync(path, "utf8")).map((call) => ({ path, ...call })));

  test("there are lists to check", () => {
    expect(calls.length).toBeGreaterThan(40);
  });

  for (const { path, asks, about: listens } of calls) {
    const asked = /api\.(\w+\.\w+)/.exec(asks)?.[1] ?? asks.trim().slice(0, 40);
    test(`${path.split("/src/console/")[1]}: ${asked}`, () => {
      const file = path.split("/src/console/")[1] ?? "";
      if (listens === "[]") expect(timed.some((area) => asked.startsWith(area)) || (timedIn[file] ?? []).includes(asked)).toBe(true);
      else expect(listens).toMatch(/^(\[\.\.\.)?(about|listens)\.\w+/);
    });
  }
});

describe("the page asks again once its own action is answered", () => {
  test("a menu action", async () => {
    let heard = 0;
    const stop = whenAnswered(() => heard++);
    await act({ label: "Release", does: async () => ({}) });
    await act({ label: "Remove", does: async () => ({ failure: "conflict", reason: "in use" }) });
    stop();
    expect(heard).toBe(2);
  });

  test("a batch action, once every row has answered", async () => {
    let heard = 0;
    const stop = whenAnswered(() => heard++);
    await actOnEach({ label: "Remove", each: async () => ({}), done: (count) => `Removed ${count}` }, [1, 2, 3]);
    stop();
    expect(heard).toBe(1);
  });

  test("nothing when the action is off", async () => {
    let heard = 0;
    const stop = whenAnswered(() => heard++);
    await act({ label: "Stop", does: async () => ({}), off: "already stopped" });
    stop();
    expect(heard).toBe(0);
  });
});
