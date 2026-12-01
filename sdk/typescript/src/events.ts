import type { Health } from "./node.js";
import type { Cancel, DiskId, MachineId, NetworkId, NodeName, PointId } from "./common.js";
import type { Phase } from "./machine.js";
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
    | { what: "disk-created" | "disk-ready" | "disk-removed"; disk: DiskId }
    | { what: "point-captured" | "point-ready" | "point-removed"; point: PointId; of: MachineId }
    | { what: "network-created" | "network-removed"; network: NetworkId }
    | { what: "node-joined" | "node-left"; node: NodeName }
    | { what: "node-membership"; node: NodeName; to: Membership }
    | { what: "leader-elected"; node: NodeName }
    | { what: "node-health"; node: NodeName; health: Health }
  );

export interface Events {
  watch(options?: { after?: number; about?: { machine?: MachineId; node?: NodeName } } & Cancel): AsyncIterable<ClusterEvent>;
}
