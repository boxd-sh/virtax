import { afterAll, beforeAll, expect, test } from "bun:test";
import type { Api } from "../src/api/api";
import type { Event } from "../src/api/types/control";

// The cluster's events as a control node keeps them, two of one change at 11: each stream gives those past `after`
// (all after 0), and the first one opened breaks just after the first event at 11.
const log: Event[] = [
  { at: 10, time: "2026-12-01T14:04:00Z", what: "machine-phase", machine: "mch_1", from: "stopped", to: "running" },
  { at: 11, time: "2026-12-01T14:04:01Z", what: "disk-created", disk: "dsk_1" },
  { at: 11, time: "2026-12-01T14:04:01Z", what: "point-captured", point: "pnt_1", of: "mch_1" },
  { at: 12, time: "2026-12-01T14:04:02Z", what: "machine-called-off", machine: "mch_1", doing: "hibernation", why: "the pool has no room for its memory" },
];

let api: Api;
let given: Api["cluster"]["events"];
const asked: (number | undefined)[] = [];

beforeAll(async () => {
  ({ api } = await import("../src/console/console"));
  given = api.cluster.events;
  api.cluster.events = ((request: { after?: number }) => ({
    open(on: { item: (event: Event) => void; end: (ending: object) => void }) {
      asked.push(request.after);
      const first = asked.length === 1;
      let live = true;
      queueMicrotask(() => {
        for (const event of log) {
          if (!live) return;
          if (request.after !== undefined && request.after !== 0 && event.at <= request.after) continue;
          on.item(event);
          if (first && event.at === 11) {
            on.end({ failure: { class: "unavailable", reason: "the connection broke" } });
            return;
          }
        }
      });
      return { send: () => {}, close: () => (live = false) };
    },
  })) as unknown as Api["cluster"]["events"];
});

afterAll(() => {
  api.cluster.events = given;
});

const told = (events: readonly Event[]) => events.map((event) => `${event.at} ${event.what}`);
const shown = ["10 machine-phase", "11 disk-created", "11 point-captured", "12 machine-called-off"];

test("the page's one follower, broken between two events of one change, follows again from the position before and keeps each event once", async () => {
  asked.length = 0;
  const { follow, happened } = await import("../src/console/current");
  follow();
  const until = Date.now() + 5000;
  while (happened().length < 4 && Date.now() < until) await Bun.sleep(20);
  await Bun.sleep(50);
  expect(told(happened())).toEqual(shown);
  expect(asked.slice(0, 2)).toEqual([undefined, 10]);
});

test("the events page, broken between two events of one change, follows again from the position before and shows each event once", async () => {
  asked.length = 0;
  const React = await import("react");
  const { createRoot } = await import("react-dom/client");
  const { useEvents } = await import("../src/console/cluster/events");
  let last: Event[] = [];
  function Shown() {
    const events = useEvents({});
    if (events.state === "ready") last = events.value;
    return null;
  }
  const where = document.createElement("div");
  const root = createRoot(where);
  await React.act(async () => root.render(<Shown />));
  const until = Date.now() + 5000;
  while (last.length < 4 && Date.now() < until) await React.act(() => Bun.sleep(20));
  await React.act(() => Bun.sleep(50));
  root.unmount();
  expect(told(last)).toEqual(shown);
  expect(asked.slice(0, 2)).toEqual([undefined, 10]);
});
