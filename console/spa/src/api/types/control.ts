import type { NodeName, Position } from "./cluster";
import type { Conflict, Invalid, Missing, Rfc3339 } from "./failures";
import type { MachineId, Phase } from "./machine";
import type { DiskId, NetworkId, PointId } from "./model";

export type NoSuchNode = Missing<"no such node", { node: NodeName }>;
export type NotDrained = Conflict<"the worker still has machines on it", { node: NodeName }>;
export type NotWorker = Invalid<"the node is not a worker", { node: NodeName }>;
export type DiskInDoubt = Conflict<"what the disk holds cannot be vouched for: a layer it shares names a place in the pool that another layer holds", { disk: DiskId }>;

export type Event = { at: Position; time: Rfc3339 } & (
  | { what: "machine-created" | "machine-removed"; machine: MachineId }
  | { what: "machine-phase"; machine: MachineId; from: Phase; to: Phase }
  | { what: "machine-moved"; machine: MachineId; from: NodeName; to: NodeName }
  | { what: "machine-called-off"; machine: MachineId; doing: "move" | "hibernation" | "start" | "run"; why: string }
  | { what: "disk-created" | "disk-ready" | "disk-removed"; disk: DiskId }
  | { what: "point-captured" | "point-ready" | "point-removed"; point: PointId; of: MachineId }
  | { what: "point-failed"; point: PointId; of: MachineId; why: string }
  | { what: "network-created" | "network-removed"; network: NetworkId }
  | { what: "node-joined" | "node-left"; node: NodeName }
  | { what: "node-membership"; node: NodeName; to: "serving" | "draining" | "drained" }
  | { what: "node-health"; node: NodeName; to: "alive" | "dead" }
  | { what: "node-placement"; node: NodeName; to: "included" | "excluded" }
  | { what: "leader-elected"; node: NodeName }
  | { what: "changed"; of: "machine" | "disk" | "point" | "network" | "port" | "gateway" | "host" | "zone" | "certificate" | "store" | "credential" | "node"; id: string; gone?: true }
);

export const apiPort = 7400;
