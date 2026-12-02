import type { Disk, Point } from "../types/model";
import { says } from "./seed";
import { ago, between, changed, id, pick, seeded, type World } from "./state";

const GiB = 1024 ** 3;

export function many(): number {
  const asked = typeof localStorage === "undefined" ? null : localStorage.getItem("virtax.many");
  const count = asked === null ? 0 : Number.parseInt(asked, 10);
  return Number.isFinite(count) && count > 0 ? count : 0;
}

export function night(world: World, count: number): void {
  seeded(20261202, () => {
    const runners = world.machines.filter((each) => each.name?.startsWith("build-runner"));
    for (let at = 0; at < count; at++) {
      const run = `nightly-${String(at).padStart(5, "0")}`;
      const age = Math.floor(between(60, 86400 * 2));
      const disk: Disk = {
        id: id("dsk"),
        name: at % 4 === 0 ? undefined : run,
        size: (at % 5 === 0 ? 50 : 10) * GiB,
        ready: at % 97 !== 0,
        frozen: at % 3 === 0,
        says: at % 2 === 0 ? says("ghcr.io/acme/runner:3.1") : undefined,
        labels: { run: "nightly", team: at % 2 === 0 ? "ci" : "platform", ...(at % 7 === 0 ? { shard: String(at % 13) } : {}) },
        tags: at % 11 === 0 ? ["keep", "night"] : undefined,
        made: ago(age),
      };
      world.disks.push(disk);
      const of = runners.length === 0 ? pick(world.machines) : pick(runners);
      const point: Point = {
        id: id("pnt"),
        name: at % 3 === 0 ? undefined : `${run}-done`,
        of: of.id,
        shape: structuredClone(of.shape),
        disks: [{ name: "root", disk: disk.id }],
        ready: at % 89 !== 0,
        failed: at % 89 === 0 ? "its machine stopped before all of the point was kept" : undefined,
        labels: { run: "nightly" },
        made: ago(age),
      };
      world.points.push(point);
    }
  });
  const stir = (): void => {
    const disk = pick(world.disks);
    changed(world, "disk", disk.id);
    const point = pick(world.points);
    changed(world, "point", point.id);
    setTimeout(stir, between(800, 2000));
  };
  setTimeout(stir, 2000);
}
