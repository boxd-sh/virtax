"""What client.point takes and answers."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime, timedelta, timezone

from .._convert import decode
from .._ids import DiskId, MachineId, PointId
from .._proto.virtax.machine import model_pb2
from .disk import Pinned
from .machine import MachineInside, Needs, Shape, inside_of, needs_of, shape_of

__all__ = ["Point", "PointDisk"]


@dataclass(frozen=True, slots=True, kw_only=True)
class PointDisk:
    """One of a machine's disks as it was at the instant of a point, frozen, under the name the machine had it by."""

    name: str
    disk: DiskId


@dataclass(frozen=True, slots=True, kw_only=True)
class Point:
    """A machine at one instant: its memory, its processors and its devices, and its disks, all of the same moment.
    Nothing is ever restored to a point; it is only something to copy from and to create from."""

    id: PointId
    of: MachineId
    shape: Shape
    """The machine's shape at that instant."""
    disks: tuple[PointDisk, ...]
    """Each of the machine's disks as it was at that instant, frozen."""
    needs: Needs
    """What its machine needed of a worker: a machine made from the point needs the same."""
    inside: MachineInside | None
    """For an oci machine: what it ran and was given at that instant, with each secret as the reference to it."""
    ready: bool
    """A point can be used at once on the worker its machine was on; it is ready once all of it is in the pool, and
    from then on any worker can start a machine from it and it outlives that worker."""
    failed: str | None
    """Why the point can never become ready: its machine stopped, was removed, or lost its worker before all of the
    point was kept. Such a point starts no machine and can only be removed."""
    doubtful: str | None
    """Why what one of its disks holds cannot be vouched for, in the same words as that disk's doubtful."""
    pinned: Pinned | None
    """There when the point is pinned: how far the cluster has got with keeping it on every worker."""
    name: str | None
    """What a person calls the thing. Any number of things can have the same name: only the id tells them apart."""
    labels: dict[str, str]
    tags: tuple[str, ...]
    made: datetime


def point_of(message: model_pb2.Point) -> Point:
    return Point(
        id=PointId(message.id),
        of=MachineId(message.of),
        shape=shape_of(message.shape),
        disks=tuple(decode(PointDisk, disk) for disk in message.disks),
        needs=needs_of(message),
        inside=inside_of(message.inside) if message.HasField("inside") else None,
        ready=message.ready,
        failed=message.failed if message.HasField("failed") and message.failed else None,
        doubtful=message.doubtful if message.HasField("doubtful") and message.doubtful else None,
        pinned=decode(Pinned, message.pinned) if message.HasField("pinned") else None,
        name=message.name or None,
        labels=dict(message.labels),
        tags=tuple(message.tags),
        made=datetime.fromtimestamp(message.made.seconds, timezone.utc)
        + timedelta(microseconds=message.made.nanos // 1000),
    )
