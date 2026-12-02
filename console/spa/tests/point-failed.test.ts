import { describe, expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { Point } from "../src/api/types/model";
import type { Event } from "../src/api/types/control";
import { about, matches } from "../src/console/about";
import { EventWords, stress } from "../src/console/cluster/event";
import { machineFrom, pointActions, startsMachines } from "../src/console/points/actions";
import { stillComing } from "../src/console/points/sheet";

const base = { at: 1, time: "2026-12-02T05:10:00Z" };
const failed: Event = { ...base, what: "point-failed", point: "pnt_1", of: "mch_1", why: "its machine stopped before all of the point was kept" };
const start: Event = { ...base, what: "machine-called-off", machine: "mch_1", doing: "start", why: "the point it was to start from could not be kept" };

function words(event: Event): string {
  return renderToStaticMarkup(createElement(EventWords, { event }))
    .replace(/<[^>]+>/g, " ")
    .replace(/\s+/g, " ")
    .trim();
}

const point: Point = { id: "pnt_1", of: "mch_1", shape: { cpus: 1, memory: 1 << 30, kind: "oci", devices: [] }, disks: [], ready: false, made: base.time } as Point;

describe("a point that can never become ready", () => {
  test("its event says which point of which machine could not be kept, and why", () => {
    expect(words(failed)).toMatch(/ of .* could not be kept: its machine stopped before all of the point was kept$/);
    expect(stress(failed)).toBe("plain");
  });

  test("the points it is about ask again when it fails", () => {
    expect(matches(failed, about.point)).toBe(true);
    expect(matches(failed, about.machine)).toBe(false);
  });

  test("its sheet waits for it only while it can still become ready", () => {
    expect(stillComing(point)).toBe(true);
    expect(stillComing({ ...point, ready: true })).toBe(false);
    expect(stillComing({ ...point, failed: "its machine stopped before all of the point was kept" })).toBe(false);
  });

  test("neither its sheet, its menu nor its row in the machine's points offers a machine from it", () => {
    const lost = { ...point, failed: "its machine stopped before all of the point was kept" };
    const offers = (one: Point) => pointActions(one, () => {}).some((action) => action !== "line" && action.label === "New machine from this point");
    expect(startsMachines(point)).toBe(true);
    expect(offers(point)).toBe(true);
    expect(startsMachines(lost)).toBe(false);
    expect(offers(lost)).toBe(false);
    expect(machineFrom(point).map((action) => action.label)).toEqual(["New machine from this point"]);
    expect(machineFrom(lost)).toEqual([]);
  });
});

describe("a start that was called off", () => {
  test("its event names the start, the machine and why", () => {
    expect(words(start)).toMatch(/^The start of .* was called off: the point it was to start from could not be kept$/);
    expect(stress(start)).toBe("warning");
    expect(matches(start, about.machine)).toBe(true);
  });
});
