import type { Point } from "@/api/types/model";
import type { Action, ForEach } from "@/ui/action";
import { api } from "../console";
import { go } from "../places";
import { called, counted } from "../words";

export function startsMachines(point: Point): boolean {
  return point.failed === undefined;
}

export function machineFrom(point: Point): Action[] {
  return startsMachines(point) ? [{ label: "New machine from this point", does: async () => go({ at: "machines", open: { new: { point: point.id } } }) }] : [];
}

export function pointActions(point: Point, describe: () => void): (Action | "line")[] {
  const name = called(point, point.id);
  return [
    ...machineFrom(point),
    { label: "Edit name, labels and tags", does: async () => describe() },
    point.pinned
      ? { label: "Unpin", does: () => api.point.unpin({ point: point.id }), done: `Unpinned ${name}` }
      : {
          label: "Pin to every worker",
          does: () => api.point.pin({ point: point.id }),
          off: point.failed !== undefined ? "The point can never be used" : point.ready ? undefined : "The point is still being kept",
          done: `Pinned ${name}`,
        },
    "line",
    {
      label: "Remove",
      emphasis: "danger",
      does: () => api.point.remove({ point: point.id }),
      asks: {
        title: `Remove the point ${name}?`,
        says: "The point and its frozen disks are gone for good. What was already made from it keeps working.",
        confirm: "Remove point",
        typed: name,
      },
      done: `Removed the point ${name}`,
    },
  ];
}

export const forEachPoint: ForEach<Point>[] = [
  {
    label: "Remove",
    emphasis: "danger",
    each: (point) => api.point.remove({ point: point.id }),
    asks: (count) => ({
      title: `Remove ${counted(count, "point", "points")}?`,
      says: "The points and their frozen disks are gone for good. What was already made from them keeps working.",
      confirm: `Remove ${counted(count, "point", "points")}`,
      typed: `${count}`,
    }),
    done: (count) => `Removed ${counted(count, "point", "points")}`,
  },
];
