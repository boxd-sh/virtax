import type { Bytes } from "./machine";
import type { NodeName } from "./cluster";
import type { Invalid, Missing, Rfc3339, Unavailable } from "./failures";

export type ClusterId = string;
export type LicenseText = string;
export type LicenseId = string;
export type Feature = "usage-reports-opt-out";
export type Terms = "noncommercial" | "small-company" | "evaluation" | "commercial";
export type Rejection = "not-a-license" | "newer-format" | "unknown-key" | "bad-signature" | "other-cluster" | "unbound-evaluation" | "bad-dates";

export const termsSaid: Record<Terms, string> = {
  noncommercial: "Noncommercial use",
  "small-company": "Small Company Exception",
  evaluation: "Evaluation",
  commercial: "Commercial license",
};

export const requestAt = "https://virtax.dev/register";

export function requestFor(cluster: ClusterId | undefined): string {
  return cluster === undefined ? requestAt : `${requestAt}?cluster=${encodeURIComponent(cluster)}`;
}

export const rejections: Record<Rejection, string> = {
  "not-a-license": "The text is not a virtax license.",
  "newer-format": "The license was made for a newer virtax. Upgrade the cluster, then install it.",
  "unknown-key": "The license is signed by a key this build of virtax does not know.",
  "bad-signature": "The license's signature does not hold. The text may be cut short or changed.",
  "other-cluster": "The license is for another cluster.",
  "unbound-evaluation": "An evaluation license names the cluster it is for, and this one names none.",
  "bad-dates": "The license's dates do not read.",
};

export type License = {
  id: LicenseId;
  licensee: string;
  issued: Rfc3339;
  expires: Rfc3339;
  grace: number;
  terms?: Terms;
  cluster?: ClusterId;
  features: Feature[];
};

export type Held = { state: "valid" | "expiring-soon" | "grace" | "expired"; license: License };

export type Licensed = { state: "none" } | Held | { state: "rejected"; why: Rejection };

export type LicenseState = Licensed["state"];

export type LicenseSeen = { cluster?: ClusterId } & Licensed;

export type NotTaken = Invalid<"the text is not a license this cluster takes", { why: Rejection }>;
export type NoLicense = Missing<"the cluster has no license">;
export type RulesNotAgreed = Unavailable<"the cluster's nodes do not all run a build that can do this yet", { needs: unknown; agreed: unknown; waitsFor: NodeName[] }>;

export type NodeSize = { kind: "control" | "worker" | "ingress"; cpus?: number; memory?: Bytes };

export type UsageReport = {
  format: number;
  cluster: ClusterId;
  release: string;
  commit: string;
  sent: Rfc3339;
  license: { state: "none" | "rejected" } | { state: "valid" | "expiring-soon" | "grace" | "expired"; id: LicenseId; licensee: string; features: Feature[] };
  nodes: NodeSize[];
  controls: number;
  workers: number;
  ingress: number;
  workerCpus: number;
  workerMemory: Bytes;
  machines: number;
  machineCpus: number;
  machineMemory: Bytes;
  disks: number;
  networks: number;
  points: number;
};

export type Because = "not-turned-off" | "no-opt-out" | "turned-off" | "no-cluster-id";

export const reasons: Record<Because, string> = {
  "not-turned-off": "Reports are sent. The cluster's configuration does not turn them off.",
  "no-opt-out": "Reports are sent. The configuration turns them off, which takes a license that allows it, and the cluster has none.",
  "turned-off": "Reports are not sent. The configuration turns them off, and the cluster's license allows it.",
  "no-cluster-id": "Reports are not sent yet. The cluster is given its id once all its nodes run a version that knows it.",
};

export const receiver = "telemetry.boxd.sh";

export type Reporting = {
  sent: boolean;
  because: Because;
  last?: Rfc3339;
  next?: UsageReport;
};
