import type { NodeName } from "@/api/types/cluster";
import type { Event } from "@/api/types/control";
import type { MachineId } from "@/api/types/machine";
import type { DiskId, NetworkId, PointId } from "@/api/types/model";
import { Button } from "@/ui/button";
import type { Stress } from "@/ui/feed";
import { Children, type ReactNode } from "react";
import { go, type Place } from "../places";
import { called } from "../words";

function Link({ words, to }: { words: string; to?: Place }) {
  if (!to) return <span>{words}</span>;
  return (
    <Button emphasis="quiet" size="small" does={() => go(to)}>
      {words}
    </Button>
  );
}

function Machine({ id, gone }: { id: MachineId; gone?: boolean }) {
  return <Link words={`machine ${called({}, id)}`} to={gone ? undefined : { at: "machines", open: id, tab: "overview" }} />;
}

function Disk({ id, gone }: { id: DiskId; gone?: boolean }) {
  return <Link words={`disk ${called({}, id)}`} to={gone ? undefined : { at: "disks", open: id }} />;
}

function Point({ id, gone }: { id: PointId; gone?: boolean }) {
  return <Link words={`point ${called({}, id)}`} to={gone ? undefined : { at: "points", open: id }} />;
}

function Network({ id, gone }: { id: NetworkId; gone?: boolean }) {
  return <Link words={`network ${called({}, id)}`} to={gone ? undefined : { at: "networks", open: id }} />;
}

function Node({ name, gone }: { name: NodeName; gone?: boolean }) {
  return <Link words={`node ${name}`} to={gone ? undefined : { at: "nodes", open: name }} />;
}

type Changed = Extract<Event, { what: "changed" }>;

const kinds: Record<Changed["of"], string> = {
  machine: "machine",
  disk: "disk",
  point: "point",
  network: "network",
  port: "public port",
  gateway: "SSH gateway",
  host: "host",
  zone: "zone",
  certificate: "certificate",
  store: "secret store",
  credential: "registry credentials",
  node: "node",
};

const places: Record<Changed["of"], (id: string) => Place> = {
  machine: (id) => ({ at: "machines", open: id }),
  disk: (id) => ({ at: "disks", open: id }),
  point: (id) => ({ at: "points", open: id }),
  network: (id) => ({ at: "networks", open: id }),
  port: (id) => ({ at: "ports", open: id }),
  gateway: (id) => ({ at: "gateways", open: id }),
  credential: (id) => ({ at: "credentials", open: id }),
  host: (id) => ({ at: "hosts", open: id }),
  zone: (id) => ({ at: "zones", open: id }),
  certificate: (id) => ({ at: "certificates", open: id }),
  store: (id) => ({ at: "secrets", open: id }),
  node: (id) => ({ at: "nodes", open: id }),
};

function where(event: Changed): Place {
  return places[event.of](event.id);
}

function Line({ children }: { children: ReactNode }) {
  return (
    <span className="[&_[data-slot=button]]:h-auto [&_[data-slot=button]]:rounded-s [&_[data-slot=button]]:px-0 [&_[data-slot=button]]:align-baseline [&_[data-slot=button]]:font-mono [&_[data-slot=button]]:text-[length:inherit] [&_[data-slot=button]]:leading-[inherit] [&_[data-slot=button]]:font-regular [&_[data-slot=button]]:text-[color:inherit] [&_[data-slot=button]]:underline [&_[data-slot=button]]:decoration-line-strong [&_[data-slot=button]]:underline-offset-2 [&_[data-slot=button]:hover]:bg-transparent [&_[data-slot=button]:hover]:decoration-current">
      {Children.toArray(children).flatMap((child, at) => (at === 0 ? [child] : [" ", child]))}
    </span>
  );
}

function ChangedWords({ event }: { event: Changed }) {
  const thing = `${kinds[event.of]} ${called({}, event.id)}`;
  if (event.gone)
    return (
      <Line>
        <span>Removed</span>
        <Link words={thing} />
      </Line>
    );
  return (
    <Line>
      <Link words={thing} to={where(event)} />
      <span>was made or changed</span>
    </Line>
  );
}

const memberships = {
  serving: "is serving",
  draining: "is draining: it accepts no new machines and is moving its machines to other workers",
  drained: "is drained: it has no machines left and can leave",
} as const;

export function EventWords({ event }: { event: Event }) {
  switch (event.what) {
    case "machine-created":
      return <Line><span>Created</span><Machine id={event.machine} /></Line>;
    case "machine-removed":
      return <Line><span>Removed</span><Machine id={event.machine} gone /></Line>;
    case "machine-phase":
      return <Line><Machine id={event.machine} /><span>{`went from ${event.from} to ${event.to}`}</span></Line>;
    case "machine-moved":
      return <Line><Machine id={event.machine} /><span>moved from</span><Node name={event.from} /><span>to</span><Node name={event.to} /></Line>;
    case "machine-called-off":
      return <Line><span>{event.doing === "move" ? "The move of" : event.doing === "start" ? "The start of" : "The hibernation of"}</span><Machine id={event.machine} /><span>{`was called off: ${event.why}`}</span></Line>;
    case "disk-created":
      return <Line><span>Created</span><Disk id={event.disk} /></Line>;
    case "disk-ready":
      return <Line><Disk id={event.disk} /><span>is ready</span></Line>;
    case "disk-removed":
      return <Line><span>Removed</span><Disk id={event.disk} gone /></Line>;
    case "point-captured":
      return <Line><span>Captured</span><Point id={event.point} /><span>of</span><Machine id={event.of} /></Line>;
    case "point-ready":
      return <Line><Point id={event.point} /><span>of</span><Machine id={event.of} /><span>is ready: it is in the pool, and any worker can start a machine from it</span></Line>;
    case "point-failed":
      return <Line><Point id={event.point} /><span>of</span><Machine id={event.of} /><span>{`could not be kept: ${event.why}`}</span></Line>;
    case "point-removed":
      return <Line><span>Removed</span><Point id={event.point} gone /><span>of</span><Machine id={event.of} /></Line>;
    case "network-created":
      return <Line><span>Created</span><Network id={event.network} /></Line>;
    case "network-removed":
      return <Line><span>Removed</span><Network id={event.network} gone /></Line>;
    case "node-joined":
      return <Line><Node name={event.node} /><span>joined the cluster</span></Line>;
    case "node-left":
      return <Line><Node name={event.node} gone /><span>left the cluster</span></Line>;
    case "node-membership":
      return <Line><Node name={event.node} /><span>{memberships[event.to]}</span></Line>;
    case "node-health":
      return <Line><Node name={event.node} /><span>{event.to === "alive" ? "is alive again" : "is dead: it has not been heard from for longer than the cluster allows. Its machines are not moved"}</span></Line>;
    case "node-placement":
      return <Line><Node name={event.node} /><span>{event.to === "included" ? "is included again: new machines may be placed on it" : "is excluded: no new machines are placed on it, and the machines it has keep running"}</span></Line>;
    case "leader-elected":
      return <Line><Node name={event.node} /><span>was elected leader</span></Line>;
    case "changed":
      return <ChangedWords event={event} />;
  }
}

export function stress(event: Event): Stress {
  if (event.what === "node-health") return event.to === "dead" ? "bad" : "plain";
  if (event.what === "machine-called-off") return "warning";
  if (event.what === "node-membership" && event.to === "draining") return "warning";
  if (event.what === "node-placement" && event.to === "excluded") return "warning";
  if (event.what === "leader-elected") return "quiet";
  if (event.what === "changed") return "quiet";
  return "plain";
}
