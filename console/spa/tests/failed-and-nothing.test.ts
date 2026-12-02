import { describe, expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { Host } from "../src/api/types/names";
import type { Point } from "../src/api/types/model";
import { pointsAt } from "../src/console/ingress/hosts";
import { PointMark } from "../src/console/marks";
import { pointActions } from "../src/console/points/actions";

const point = { id: "pnt_1", of: "mch_1", shape: { cpus: 1, memory: 1 << 30, kind: "oci", devices: [] }, disks: [], ready: false, made: "2026-12-02T05:00:00Z" } as Point;
const failed: Point = { ...point, failed: "its machine stopped before all of the point was kept" };

function text(element: ReturnType<typeof createElement>): string {
  return renderToStaticMarkup(element)
    .replace(/<[^>]+>/g, " ")
    .replace(/\s+/g, " ")
    .trim();
}

function labels(of: Point): string[] {
  return pointActions(of, () => {}).flatMap((action) => (action === "line" ? [] : [action.label]));
}

describe("a point that can never become ready", () => {
  test("is marked failed before anything else, even while it is not ready", () => {
    expect(text(createElement(PointMark, { point: failed }))).toBe("failed");
    expect(text(createElement(PointMark, { point }))).toBe("on its worker only");
    expect(text(createElement(PointMark, { point: { ...point, ready: true } }))).toBe("ready");
  });

  test("offers no machine from it, and can still be removed", () => {
    expect(labels(point)).toContain("New machine from this point");
    expect(labels(failed)).not.toContain("New machine from this point");
    expect(labels(failed)).toContain("Remove");
  });
});

describe("a host whose machine was removed", () => {
  const host = { id: "hst_1", hostname: "demo.acme.dev", mode: "http", dns: { by: "owner", addresses: [] }, resolves: true, ready: true, made: "2026-12-02T05:00:00Z" } as Host;

  test("points at nothing, and says why", () => {
    expect(pointsAt(host)).toBe("Nothing: its machine was removed");
  });
});
