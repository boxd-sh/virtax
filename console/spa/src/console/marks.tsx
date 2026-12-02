import type { Health, Member, Placed, Placement } from "@/api/types/cluster";
import type { Certificate } from "@/api/types/certificates";
import type { Host, Zone } from "@/api/types/names";
import type { Phase } from "@/api/types/machine";
import type { Disk, Point } from "@/api/types/model";
import { StatusMark, type Tone } from "@/ui/status";

const phases: Record<Phase, Tone> = { running: "good", paused: "resting", hibernated: "resting", stopped: "resting" };

export function PhaseMark({ machine }: { machine: Pick<Placed, "phase" | "wanted"> }) {
  if (machine.phase !== machine.wanted) return <StatusMark tone="busy" label={machine.phase} toward={machine.wanted} />;
  return <StatusMark tone={phases[machine.phase]} label={machine.phase} />;
}

export function DiskMark({ disk }: { disk: Disk }) {
  if (disk.failed !== undefined) return <StatusMark tone="bad" label="failed" />;
  if (!disk.ready) return <StatusMark tone="busy" label="being made" />;
  if (disk.frozen) return <StatusMark tone="resting" label="frozen" />;
  return <StatusMark tone="good" label="ready" />;
}

export function PointMark({ point }: { point: Point }) {
  if (point.failed !== undefined) return <StatusMark tone="bad" label="failed" />;
  return point.ready ? <StatusMark tone="good" label="ready" /> : <StatusMark tone="busy" label="on its worker only" />;
}

export function HealthMark({ health }: Health) {
  return health === "alive" ? <StatusMark tone="good" label="alive" /> : <StatusMark tone="bad" label="dead" />;
}

export function MembershipMark({ member }: { member: Member }) {
  if (member.membership === "draining") return <StatusMark tone="warning" label="draining" />;
  if (member.membership === "drained") return <StatusMark tone="resting" label="drained" />;
  return <StatusMark tone="good" label="serving" />;
}

export function PlacementMark({ placement }: Placement) {
  return placement === "included" ? <StatusMark tone="good" label="included" /> : <StatusMark tone="warning" label="excluded" />;
}

export function CertificateMark({ certificate }: { certificate: Certificate }) {
  const state = certificate.state;
  const tone: Tone = state === "issued" ? "good" : state === "pending" ? "busy" : "bad";
  return <StatusMark tone={tone} label={state} />;
}

export function HostMark({ host }: { host: Host }) {
  if (host.ready) return <StatusMark tone="good" label="ready" />;
  return <StatusMark tone="busy" label={host.resolves ? "waiting for its certificate" : "waiting for its name"} />;
}

export function ZoneMark({ zone }: { zone: Zone }) {
  return zone.delegated ? <StatusMark tone="good" label="handed to the cluster" /> : <StatusMark tone="warning" label="not handed over yet" />;
}
