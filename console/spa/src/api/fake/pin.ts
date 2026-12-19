import type { Member, NodeName } from "../types/cluster";
import type { NoSuchNode, NotWorker } from "../types/control";
import type { Architecture, Bytes } from "../types/machine";
import type { NoRoomToPin, Pinned, WorkerOtherArchitecture } from "../types/model";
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

type Refused = NoRoomToPin | NoSuchNode | NotWorker | WorkerOtherArchitecture;

/** A pin as it is answered at once, to the workers named or to all: refused whole where a named one cannot have it or a worker lacks the room. What was on a worker it is still to be on stays. */
export function pinning(world: World, architecture: Architecture | undefined, size: Bytes, named: NodeName[] | undefined, before: Pinned | undefined): Pinned | Refused {
  const to = named !== undefined && named.length > 0 ? [...new Set(named)] : undefined;
  let workers = workersOf(world, architecture);
  if (to) {
    for (const name of to) {
      const member = world.members.find((each) => each.name === name);
      if (!member && !world.controls.some((each) => each.name === name)) return { failure: "missing", reason: "no such node", node: name };
      if (member?.kind !== "worker") return { failure: "invalid", reason: "the node is not a worker", node: name };
      const has = member.has?.architecture ?? "x86-64";
      if (architecture !== undefined && has !== architecture) return { failure: "conflict", reason: "the worker is of another architecture than what is pinned", worker: name, architecture: has, pinned: architecture };
    }
    workers = workers.filter((worker) => to.includes(worker.name));
  }
  for (const worker of workers) {
    const has = room(worker);
    if (has !== undefined && has < size) return { failure: "exhausted", reason: "a worker's own disk has no room to keep all of it", worker: worker.name, lacks: size - has };
  }
  const on = (before?.on ?? []).filter((name) => workers.some((worker) => worker.name === name));
  return { on, ...(to ? { to } : {}), workers: workers.length, ...(on.length < workers.length ? { waiting: "it is being fetched" } : {}) };
}

/** Each worker it is to be on fetches it by itself, one after another, while it stays pinned there. */
export function spread(world: World, architecture: Architecture | undefined, pinnedOf: () => Pinned | undefined, told: () => void): void {
  const first = pinnedOf();
  if (!first) return;
  const names: NodeName[] = first.to ?? workersOf(world, architecture).map((worker) => worker.name);
  names.forEach((name, at) =>
    later(800 + at * 900, 1500 + at * 900, () => {
      const pinned = pinnedOf();
      if (!pinned || pinned.on.includes(name) || pinned.on.length >= pinned.workers) return;
      if (pinned.to && !pinned.to.includes(name)) return;
      pinned.on = [...pinned.on, name];
      if (pinned.on.length >= pinned.workers) delete pinned.waiting;
      told();
    }),
  );
}
