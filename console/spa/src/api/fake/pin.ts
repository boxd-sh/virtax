import type { Member, NodeName } from "../types/cluster";
import type { Architecture, Bytes } from "../types/machine";
import type { NoRoomToPin, Pinned } from "../types/model";
import { later, type World } from "./state";

type Worker = Extract<Member, { kind: "worker" }>;

/** The workers of its architecture; every worker of the cluster for a disk that says none. */
function workersOf(world: World, architecture: Architecture | undefined): Worker[] {
  return world.members.filter((member): member is Worker => member.kind === "worker" && (architecture === undefined || (member.has?.architecture ?? "x86-64") === architecture));
}

/** The room a worker's own disk has for what is pinned: its disk less what it holds, as far as it said. */
function room(worker: Worker): Bytes | undefined {
  return worker.disk === undefined ? undefined : worker.disk - (worker.diskUsed ?? 0);
}

/** A pin as it is answered at once: on no worker yet, or refused whole where a worker lacks the room. */
export function pinning(world: World, architecture: Architecture | undefined, size: Bytes): Pinned | NoRoomToPin {
  const workers = workersOf(world, architecture);
  for (const worker of workers) {
    const has = room(worker);
    if (has !== undefined && has < size) return { failure: "exhausted", reason: "a worker's own disk has no room to keep all of it", worker: worker.name, lacks: size - has };
  }
  return workers.length > 0 ? { on: [], workers: workers.length, waiting: "it is being fetched" } : { on: [], workers: 0 };
}

/** Each worker of its architecture fetches it by itself, one after another, while it stays pinned. */
export function spread(world: World, architecture: Architecture | undefined, pinnedOf: () => Pinned | undefined, told: () => void): void {
  const names: NodeName[] = workersOf(world, architecture).map((worker) => worker.name);
  names.forEach((name, at) =>
    later(800 + at * 900, 1500 + at * 900, () => {
      const pinned = pinnedOf();
      if (!pinned || pinned.on.includes(name)) return;
      pinned.on = [...pinned.on, name];
      if (pinned.on.length >= pinned.workers) delete pinned.waiting;
      told();
    }),
  );
}
