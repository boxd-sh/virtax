import type { Bytes } from "./common.js";
import type { ClusterId, Feature, LicenseId } from "./license.js";
import type { NodeKind } from "./node.js";

/** One node of the cluster: its kind, and its host's processors and memory as far as it has said. Never its name or its address. */
export interface NodeSize {
  readonly kind: NodeKind;
  readonly cpus?: number;
  readonly memory?: Bytes;
}

/** How the cluster stands with its license, as a usage report tells it. */
export type ReportLicense =
  | { readonly state: "none" | "rejected" }
  | { readonly state: "valid" | "expiring-soon" | "grace" | "expired"; readonly id: LicenseId; readonly licensee: string; readonly features: readonly Feature[] };

/** One usage report: exactly what the cluster sends boxd. */
export interface UsageReport {
  /** Which form of report this is: 1. */
  readonly format: number;
  readonly cluster: ClusterId;
  /** The release the control node that sends the report came from. */
  readonly release: string;
  /** The commit that control node was built from. */
  readonly commit: string;
  readonly sent: Date;
  readonly license: ReportLicense;
  /** Every control node, worker and ingress node: by kind, then by processors, then by memory. */
  readonly nodes: readonly NodeSize[];
  /** How many control nodes the configuration names. */
  readonly controls: number;
  /** How many workers are members. */
  readonly workers: number;
  /** How many ingress nodes are members. */
  readonly ingress: number;
  /** The processors of all workers together, as far as they have said. */
  readonly workerCpus: number;
  /** The memory of all workers together, as far as they have said. */
  readonly workerMemory: Bytes;
  /** How many machines there are, in any phase. */
  readonly machines: number;
  /** The processors given to all machines together. */
  readonly machineCpus: number;
  /** The memory given to all machines together. */
  readonly machineMemory: Bytes;
  readonly disks: number;
  readonly networks: number;
  /** How many points callers have; a hibernated machine's own point is not one. */
  readonly points: number;
}

/** Whether the cluster sends its usage reports, and why. */
export type Because = "not-turned-off" | "no-opt-out" | "turned-off" | "no-cluster-id";

export interface Reporting {
  /** Whether the cluster sends its reports now. */
  readonly sent: boolean;
  readonly because: Because;
  /** When the leader last sent a report the receiver took; not there when it has sent none since it began to lead. */
  readonly last?: Date;
  /** The report exactly as it would be sent this instant; not there only while the cluster has no id yet. */
  readonly next?: UsageReport;
}

export interface UsageReports {
  /** Whether the cluster sends its reports and why, when the leader last sent one, and the report as it would be sent this instant. */
  get(): Promise<Reporting>;
}
