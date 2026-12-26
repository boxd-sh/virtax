"""What client.cluster takes and answers."""

from __future__ import annotations

import typing
from dataclasses import dataclass
from datetime import datetime
from typing import Any, ClassVar, Literal, TypeVar

from .._convert import decode
from .._ids import Build, DiskId, MachineId, NetworkId, NodeName, PointId, Position, Rules
from .disk import Architecture
from .machine import Has, Phase

__all__ = [
    "Applies",
    "ArchitectureTotals",
    "Changed",
    "Control",
    "DiskCreated",
    "DiskReady",
    "DiskRemoved",
    "EndpointSeen",
    "Event",
    "Health",
    "Ingress",
    "LeaderElected",
    "Learner",
    "LinkSeen",
    "MachineCalledOff",
    "MachineCreated",
    "MachineMoved",
    "MachinePhase",
    "MachineRemoved",
    "Member",
    "Membership",
    "NetworkCreated",
    "NetworkRemoved",
    "Node",
    "NodeHealth",
    "NodeJoined",
    "NodeLeft",
    "NodeMembership",
    "NodePlacement",
    "NodesAnswer",
    "Placement",
    "PointCaptured",
    "PointFailedEvent",
    "PointReady",
    "PointRemoved",
    "PoolAnswer",
    "PoolHandedTo",
    "PoolVolumeSeen",
    "Raise",
    "RaiseWaitsFor",
    "Totals",
    "UnknownEvent",
    "VersionAnswer",
    "Worker",
]

T = TypeVar("T")

Membership = Literal["serving", "draining", "drained"]
"""Serving; draining: takes no new machines and is moving the ones it has to other workers; drained: has no machines
left and may leave."""
Placement = Literal["included", "excluded"]
"""Whether new machines may be placed on the worker; an excluded worker keeps the machines it has."""
Health = Literal["alive", "dead"]
"""What the health checks last found: dead once the node has sent nothing for longer than the cluster allows, alive
again as soon as it sends. Nothing is moved off a node because it is dead."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Applies:
    """The rules a build can apply changes by: every one from the oldest it still knows to the newest it knows."""

    from_: Rules
    to: Rules


@dataclass(frozen=True, slots=True, kw_only=True)
class LinkSeen:
    link: str
    up: bool
    """Whether the session on this link is up, as the worker last said. A worker says a session up only once it has
    held for ten seconds, and says it down at once."""


@dataclass(frozen=True, slots=True, kw_only=True)
class EndpointSeen:
    """A host's endpoint as the cluster knows it, from what the worker on that host says each time it reports."""

    as_: int
    endpoint: str
    links: tuple[LinkSeen, ...]


@dataclass(frozen=True, slots=True, kw_only=True)
class Control:
    """A control node: votes on changes and is the only kind that writes them; the leader is always one of these.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    kind: ClassVar[str] = "control"
    name: NodeName
    at: str
    """Where the control nodes can reach the node: a host name or an IP address, with no port."""
    build: Build | None
    """The build this control node runs, once it has said."""
    applies: Applies | None
    """The rules its build can apply, once it has said."""
    cpus: int | None
    """How many processors the node's host has, once the node has said."""
    memory_total: int | None
    """How much memory the node's host has, in bytes, once the node has said."""
    architecture: Architecture | str | None
    """The architecture of the node's host, as the node last said; not there before rules 8, nor for a node that has
    not said."""
    held: str | None
    """What holds the node up while it is alive, in plain words, as it says itself; none when nothing does."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Worker:
    """A worker that is a member: runs the machines.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    kind: ClassVar[str] = "worker"
    name: NodeName
    at: str
    """Where the control nodes can reach the node: a host name or an IP address, with no port."""
    cpus: int | None
    """How many processors the worker has, once it has said."""
    memory_total: int | None
    """How much memory the worker has, once it has said."""
    memory_in_use: int | None
    """How much of its memory is in use now, by its machines and by everything else on it, as the worker last said."""
    memory_reclaimable: int | None
    """How much of its memory the worker's kernel holds only until something needs it, the page cache above all, as
    the worker last said. It is not counted in the memory in use."""
    memory_given: int | None
    """The memory of the machines placed on it, added up: what they were given, which can be more than the worker
    has."""
    pool: int | None
    """How much of the pool the worker has been handed to keep disks and memory in, as the cluster's state has it."""
    pool_free: int | None
    """How much of that no layer holds, as the cluster's state has it."""
    disk: int | None
    """How large the worker's own disk for local data is."""
    disk_used: int | None
    """How much of that disk is in use, by anything at all, as the worker last said."""
    disk_unpushed: int | None
    """How much of what is on it is not in the pool yet, and would be lost if the worker's disk were lost."""
    disk_cached: int | None
    """How much of what is on it is in the pool as well, and is kept on the worker only so that it is read fast."""
    memory_put_away: int | None
    """How much of its machines' memory the worker has put away on its own disk, as it last said."""
    put_away_room: int | None
    """How much room the worker has left to put memory away, as it last said."""
    overcommit: float | Literal["disabled"] | None
    """The most its machines may be given, as a multiple of its memory: what the worker's own configuration says, once
    the worker has said it, and 2 until then."""
    endpoint: EndpointSeen | None
    """The endpoint the worker's host has in a fabric, as the worker last said; not there on a worker whose host has
    none. From rules 7."""
    has: Has | None
    """What the worker has of what a machine can need, its architecture first, as the worker last said. From rules 8;
    a worker that has not said is x86-64."""
    membership: Membership | str
    placement: Placement | str
    health: Health | str
    build: Build | None
    """The build the node runs, as it last said with what it sends the control nodes."""
    applies: Applies | None
    """The rules the node's build can apply, as it last said with what it sends the control nodes."""
    held: str | None
    """What holds the node up while it is alive, in plain words, as the node itself says; not there when nothing is
    wrong."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Ingress:
    """An ingress node that is a member: where the outside reaches virtax. It is serving for as long as it is a member:
    only a worker drains.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    kind: ClassVar[str] = "ingress"
    name: NodeName
    at: str
    """Where the control nodes can reach the node: a host name or an IP address, with no port."""
    cpus: int | None
    """How many processors the node's host has, once the node has said."""
    memory_total: int | None
    """How much memory the node's host has, once the node has said."""
    architecture: Architecture | str | None
    """The architecture of the node's host, as the node last said; not there before rules 8, nor for a node that has
    not said."""
    membership: Literal["serving"] | str
    health: Health | str
    build: Build | None
    """The build the node runs, as it last said with what it sends the control nodes."""
    applies: Applies | None
    """The rules the node's build can apply, as it last said with what it sends the control nodes."""
    held: str | None
    """What holds the node up while it is alive, in plain words, as the node itself says; not there when nothing is
    wrong."""


Member = Worker | Ingress
"""A member of the cluster: a worker or an ingress node."""
Node = Control | Worker | Ingress
"""One node: a control node or a member."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Learner:
    """A node that is to join: it receives every change, and never votes and never writes."""

    kind: Literal["worker", "ingress"]
    name: NodeName | str
    at: str
    """Where the control nodes can reach the node: a host name or an IP address, with no port."""


def _architecture(message: Any) -> Architecture | str | None:
    if not message.HasField("has"):
        return None
    return decode(Has, message.has).architecture


def read_control(message: Any) -> Control:
    return decode(Control, message, architecture=_architecture(message))


def read_member(message: Any) -> Member:
    """A member as the wire's virtax.cluster.Member has it."""
    which = message.node.WhichOneof("kind")
    named = getattr(message.node, which) if which is not None else message.node.worker
    if which == "ingress":
        return decode(Ingress, message, name=named.name, at=named.at, architecture=_architecture(message))
    overcommit: float | Literal["disabled"] | None = None
    if message.HasField("overcommit"):
        most = message.overcommit.WhichOneof("most")
        overcommit = message.overcommit.times if most == "times" else "disabled" if most == "disabled" else None
    return decode(Worker, message, name=named.name, at=named.at, overcommit=overcommit)


def read_node(message: Any) -> Node:
    """A node as the wire's NodeAnswer has it."""
    if message.WhichOneof("node") == "control":
        return read_control(message.control)
    return read_member(message.member)


@dataclass(frozen=True, slots=True, kw_only=True)
class NodesAnswer:
    controls: tuple[Control, ...]
    members: tuple[Member, ...]
    leader: NodeName | None
    """The control node that leads now; none while they are electing one."""


def read_nodes(message: Any) -> NodesAnswer:
    return NodesAnswer(
        controls=tuple(read_control(one) for one in message.controls),
        members=tuple(read_member(one) for one in message.members),
        leader=message.leader if message.HasField("leader") else None,
    )


@dataclass(frozen=True, slots=True, kw_only=True)
class RaiseWaitsFor:
    node: NodeName
    applies: Applies | None
    """What its build applies; not there when the node has not said, as one that is down has not."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Raise:
    """There while some node's build applies newer rules than the agreed ones: with the nodes that hold the raise back,
    or, when none does, with when it is due."""

    to: Rules
    """The newest rules that the build of some node applies."""
    waits_for: tuple[RaiseWaitsFor, ...]
    """The nodes that cannot apply those rules, or have not said that they can: the rules are raised no further than
    all of these can follow. None when every node can."""
    due: datetime | None
    """When the leader raises the rules, there once no node holds the raise back."""


@dataclass(frozen=True, slots=True, kw_only=True)
class VersionAnswer:
    build: Build
    """The build of the control node that answers."""
    differing: tuple[NodeName, ...]
    """The nodes that run another build than the one that answers, by name; none when all run the same."""
    rules: Rules
    """The rules the cluster applies changes by now."""
    raise_: Raise | None


@dataclass(frozen=True, slots=True, kw_only=True)
class PoolHandedTo:
    node: NodeName
    handed: int
    used: int


@dataclass(frozen=True, slots=True, kw_only=True)
class PoolVolumeSeen:
    """One volume of the pool, such as an NVMe over TCP volume or a bucket, as the cluster's state has it."""

    volume: str
    """The pool volume's name, as the configuration names it."""
    size: int
    """How large it is, as the workers see it; for a bucket, the size its configuration gives it."""
    used: int
    """How much of it layers hold: the disks' and the memory that is kept in it."""
    handed: int
    """How much of it is handed to workers to write in, used or not."""
    by: tuple[PoolHandedTo, ...]
    """The same, for each worker that has been handed some of it."""


@dataclass(frozen=True, slots=True, kw_only=True)
class PoolAnswer:
    volumes: tuple[PoolVolumeSeen, ...]
    reserve: int
    """How much of the pool is kept for what is new."""


@dataclass(frozen=True, slots=True, kw_only=True)
class ArchitectureTotals:
    """A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent
    as, in text ("7"); the wire's first value, where the wire names it so, as "unspecified"."""

    architecture: Architecture | str
    workers: int
    machines: int
    """The machines of that architecture, in any phase."""
    cpus: int
    memory: int
    memory_used: int


@dataclass(frozen=True, slots=True, kw_only=True)
class Totals:
    """What the cluster as a whole has and uses, added up from its nodes and its pool."""

    workers: int
    """The workers that are members."""
    machines: int
    """The machines there are, in any phase."""
    cpus: int
    """The processors of all workers, as far as they have said."""
    memory: int
    """The memory of all workers."""
    memory_used: int
    """The memory in use on all workers, as they last said."""
    pool: int
    """The size of every volume of the pool."""
    pool_used: int
    """How much of the pool layers hold."""
    by_architecture: tuple[ArchitectureTotals, ...]
    """The same for the workers of each architecture the cluster has, x86-64 first: what a machine of that
    architecture can be placed on. A cluster before rules 8 has x86-64 alone."""


@dataclass(frozen=True, slots=True, kw_only=True)
class _Happened:
    at: Position
    """The event's place in the cluster's history: how many changes the cluster had agreed on."""
    time: datetime


@dataclass(frozen=True, slots=True, kw_only=True)
class MachineCreated(_Happened):
    wire: ClassVar[str] = "machine_created"
    machine: MachineId


@dataclass(frozen=True, slots=True, kw_only=True)
class MachineRemoved(_Happened):
    wire: ClassVar[str] = "machine_removed"
    machine: MachineId


@dataclass(frozen=True, slots=True, kw_only=True)
class MachinePhase(_Happened):
    """A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent
    as, in text ("7"); the wire's first value, where the wire names it so, as "unspecified"."""

    wire: ClassVar[str] = "machine_phase"
    machine: MachineId
    from_: Phase | str
    to: Phase | str


@dataclass(frozen=True, slots=True, kw_only=True)
class MachineMoved(_Happened):
    wire: ClassVar[str] = "machine_moved"
    machine: MachineId
    from_: NodeName
    to: NodeName


@dataclass(frozen=True, slots=True, kw_only=True)
class MachineCalledOff(_Happened):
    """A move, a hibernation or a start of a machine was called off: the machine is where it was and as it was, and
    the reason in plain words, the worker's for a move or a hibernation and the cluster's for a start.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    wire: ClassVar[str] = "machine_called_off"
    machine: MachineId
    doing: Literal["move", "hibernation", "start", "run"] | str
    why: str


@dataclass(frozen=True, slots=True, kw_only=True)
class DiskCreated(_Happened):
    wire: ClassVar[str] = "disk_created"
    disk: DiskId


@dataclass(frozen=True, slots=True, kw_only=True)
class DiskReady(_Happened):
    wire: ClassVar[str] = "disk_ready"
    disk: DiskId


@dataclass(frozen=True, slots=True, kw_only=True)
class DiskRemoved(_Happened):
    wire: ClassVar[str] = "disk_removed"
    disk: DiskId


@dataclass(frozen=True, slots=True, kw_only=True)
class PointCaptured(_Happened):
    wire: ClassVar[str] = "point_captured"
    point: PointId
    of: MachineId


@dataclass(frozen=True, slots=True, kw_only=True)
class PointReady(_Happened):
    wire: ClassVar[str] = "point_ready"
    point: PointId
    of: MachineId


@dataclass(frozen=True, slots=True, kw_only=True)
class PointRemoved(_Happened):
    wire: ClassVar[str] = "point_removed"
    point: PointId
    of: MachineId


@dataclass(frozen=True, slots=True, kw_only=True)
class PointFailedEvent(_Happened):
    """A point could not be taken (the event point-failed; virtax.PointFailed is the failure)."""

    wire: ClassVar[str] = "point_failed"
    point: PointId
    of: MachineId
    why: str


@dataclass(frozen=True, slots=True, kw_only=True)
class NetworkCreated(_Happened):
    wire: ClassVar[str] = "network_created"
    network: NetworkId


@dataclass(frozen=True, slots=True, kw_only=True)
class NetworkRemoved(_Happened):
    wire: ClassVar[str] = "network_removed"
    network: NetworkId


@dataclass(frozen=True, slots=True, kw_only=True)
class NodeJoined(_Happened):
    wire: ClassVar[str] = "node_joined"
    node: NodeName


@dataclass(frozen=True, slots=True, kw_only=True)
class NodeLeft(_Happened):
    wire: ClassVar[str] = "node_left"
    node: NodeName


@dataclass(frozen=True, slots=True, kw_only=True)
class NodeMembership(_Happened):
    """A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent
    as, in text ("7"); the wire's first value, where the wire names it so, as "unspecified"."""

    wire: ClassVar[str] = "node_membership"
    node: NodeName
    to: Membership | str


@dataclass(frozen=True, slots=True, kw_only=True)
class NodeHealth(_Happened):
    """A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent
    as, in text ("7"); the wire's first value, where the wire names it so, as "unspecified"."""

    wire: ClassVar[str] = "node_health"
    node: NodeName
    to: Health | str


@dataclass(frozen=True, slots=True, kw_only=True)
class NodePlacement(_Happened):
    """A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent
    as, in text ("7"); the wire's first value, where the wire names it so, as "unspecified"."""

    wire: ClassVar[str] = "node_placement"
    node: NodeName
    to: Placement | str


@dataclass(frozen=True, slots=True, kw_only=True)
class LeaderElected(_Happened):
    wire: ClassVar[str] = "leader_elected"
    node: NodeName


@dataclass(frozen=True, slots=True, kw_only=True)
class Changed(_Happened):
    """A thing was made, changed or removed in a way no other event says; a reader that shows the thing gets it
    again.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    wire: ClassVar[str] = "changed"
    of: (
        Literal[
            "machine",
            "disk",
            "point",
            "network",
            "port",
            "gateway",
            "host",
            "zone",
            "certificate",
            "store",
            "node",
            "credential",
        ]
        | str
    )
    id: str
    gone: bool


@dataclass(frozen=True, slots=True, kw_only=True)
class UnknownEvent(_Happened):
    """An event of a kind this SDK does not know, which a newer cluster may send."""


Event = (
    MachineCreated
    | MachineRemoved
    | MachinePhase
    | MachineMoved
    | MachineCalledOff
    | DiskCreated
    | DiskReady
    | DiskRemoved
    | PointCaptured
    | PointReady
    | PointRemoved
    | PointFailedEvent
    | NetworkCreated
    | NetworkRemoved
    | NodeJoined
    | NodeLeft
    | NodeMembership
    | NodeHealth
    | NodePlacement
    | LeaderElected
    | Changed
    | UnknownEvent
)
"""One thing that happened in the cluster, with its place in the cluster's history."""

_EVENTS: dict[str, type[Any]] = {kind.wire: kind for kind in typing.get_args(Event) if kind is not UnknownEvent}


def read_event(message: Any) -> Event:
    """An event as the wire's virtax.control.cluster.Event has it."""
    head = decode(_Happened, message)
    which = message.WhichOneof("what")
    kind = _EVENTS.get(which) if which is not None else None
    if kind is None:
        return UnknownEvent(at=head.at, time=head.time)
    return typing.cast(Event, decode(kind, getattr(message, which), at=head.at, time=head.time))
