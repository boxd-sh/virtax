import type { Health } from "./node.js";
import type { Cancel, DiskId, MachineId, NetworkId, NodeName, PointId, Ref } from "./common.js";
import type { Machine, Phase } from "./machine.js";
import type { Membership } from "./node.js";

interface Base {
  readonly at: number;
  readonly time: Date;
}

export type ClusterEvent = Base &
  (
    | { what: "machine-created" | "machine-removed"; machine: MachineId }
    | { what: "machine-phase"; machine: MachineId; from: Phase; to: Phase }
    | { what: "machine-moved"; machine: MachineId; from: NodeName; to: NodeName }
    /** A move or a hibernation was called off: the machine is where it was and as it was; `why` is the worker's reason in plain words. */
    | { what: "machine-called-off"; machine: MachineId; doing: "move" | "hibernation" | "start" | "run"; why: string }
    | { what: "disk-created" | "disk-ready" | "disk-removed"; disk: DiskId }
    | { what: "point-captured" | "point-ready" | "point-removed"; point: PointId; of: MachineId }
    /** A point can never become ready: `why` says what stopped it from being kept. */
    | { what: "point-failed"; point: PointId; of: MachineId; why: string }
    | { what: "network-created" | "network-removed"; network: NetworkId }
    | { what: "node-joined" | "node-left"; node: NodeName }
    | { what: "node-membership"; node: NodeName; to: Membership }
    | { what: "leader-elected"; node: NodeName }
    | { what: "node-health"; node: NodeName; health: Health }
  );

export interface Events {
  watch(options?: { after?: number; about?: { machine?: Ref<Machine>; node?: NodeName } } & Cancel): AsyncIterable<ClusterEvent>;
}
