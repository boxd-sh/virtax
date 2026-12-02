import type { Api } from "../api";
import type { NoSuchPoint, PointId } from "../types/model";
import { read, until, write, type Ctx } from "./answer";
import { changed, describe, emit, matches } from "./state";

export const noSuchPoint = (point: PointId): NoSuchPoint => ({ failure: "missing", reason: "no such point", point });

export function pointArea(ctx: Ctx): Api["point"] {
  return {
    get: (request) => read(ctx, (world) => world.points.find((each) => each.id === request.point) ?? noSuchPoint(request.point)),
    list: (request) => read(ctx, (world) => ({ points: world.points.filter((each) => matches(each, request) && (!request.of || each.of === request.of)) })),
    update: (request) =>
      write(ctx, (world) => {
        const point = world.points.find((each) => each.id === request.point);
        if (!point) return noSuchPoint(request.point);
        describe(point, request);
        changed(world, "point", point.id);
        return point;
      }),
    ready: (request) =>
      read(ctx, async (world) => {
        if (!world.points.some((each) => each.id === request.point)) return noSuchPoint(request.point);
        return until(() => {
          const point = world.points.find((each) => each.id === request.point);
          if (!point) return noSuchPoint(request.point);
          return point.ready || point.failed !== undefined ? point : undefined;
        });
      }),
    remove: (request) =>
      write(ctx, (world) => {
        const point = world.points.find((each) => each.id === request.point);
        if (!point) return noSuchPoint(request.point);
        world.points = world.points.filter((each) => each !== point);
        const frozen = new Set(point.disks.map((each) => each.disk));
        world.disks = world.disks.filter((disk) => !frozen.has(disk.id) || world.points.some((other) => other.disks.some((held) => held.disk === disk.id)));
        for (const disk of frozen) emit(world, { what: "disk-removed", disk });
        emit(world, { what: "point-removed", point: point.id, of: point.of });
        return { removed: point.id };
      }),
  };
}
