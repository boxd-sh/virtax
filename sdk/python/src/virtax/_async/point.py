"""The points the cluster keeps of machines: client.point."""

from __future__ import annotations

import builtins
from collections.abc import Mapping, Sequence

from virtax._common import describe, matching, ref, refs
from virtax._ids import MachineId, NodeName, PointId
from virtax._proto.virtax.control import point_pb2
from virtax._proto.virtax.machine import model_pb2
from virtax._types.machine import Placed
from virtax._types.point import Point, point_of

from ._wire import AsyncWire, Method

_POINT = "virtax.control.point.Point"
GET = Method(_POINT, "Get", point_pb2.GetRequest, model_pb2.Point)
LIST = Method(_POINT, "List", point_pb2.ListRequest, point_pb2.ListAnswer)
UPDATE = Method(_POINT, "Update", point_pb2.UpdateRequest, model_pb2.Point)
READY = Method(_POINT, "Ready", point_pb2.ReadyRequest, model_pb2.Point)
REMOVE = Method(_POINT, "Remove", point_pb2.RemoveRequest, point_pb2.RemoveAnswer)
PIN = Method(_POINT, "Pin", point_pb2.PinRequest, model_pb2.Point)
UNPIN = Method(_POINT, "Unpin", point_pb2.UnpinRequest, model_pb2.Point)

PointRef = Point | str
"""A point, as the SDK gave it or by its id."""


class AsyncPoints:
    """The points the cluster keeps of machines."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def get(self, point: PointRef) -> Point:
        """One point, as this node's repository has it."""
        return point_of(await self._wire.unary(GET, point_pb2.GetRequest(point=ref(point, "point"))))

    async def list(
        self,
        *,
        of: Placed | MachineId | str | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> builtins.list[Point]:
        """Every point, or those of one machine; fewer when the request narrows the list to those of this very name,
        every one of these labels and every one of these tags."""
        request = point_pb2.ListRequest()
        if of is not None:
            request.of = ref(of, "of")
        matching(request.matching, name, labels, tags)
        answer = await self._wire.unary(LIST, request)
        return [point_of(one) for one in answer.points]

    async def update(
        self,
        point: PointRef,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> Point:
        """POINT's name, labels or tags, each as given; what is not given stays as it is."""
        request = point_pb2.UpdateRequest(point=ref(point, "point"))
        describe(request.described, name, labels, tags)
        return point_of(await self._wire.unary(UPDATE, request))

    async def ready(self, point: PointRef) -> Point:
        """POINT once it is ready or has failed, however long that takes."""
        return point_of(await self._wire.unary(READY, point_pb2.ReadyRequest(point=ref(point, "point"))))

    async def remove(self, point: PointRef) -> PointId:
        """Removes the point, and its frozen disks with it; what machines and disks made from it share with it stays
        for them. Answers the id of the point removed."""
        answer = await self._wire.unary(REMOVE, point_pb2.RemoveRequest(point=ref(point, "point")))
        return PointId(answer.removed)

    async def pin(self, point: PointRef, *, on: Sequence[NodeName | str] | None = None) -> Point:
        """Pins POINT to the workers `on` names, or to every worker of its architecture: its memory, its state and
        each of its disks. Answers at once, with the point as it is then; a point pinned already is pinned to what
        this says from then on."""
        request = point_pb2.PinRequest(point=ref(point, "point"))
        if on is not None:
            request.on.extend(refs(on, "on"))
        return point_of(await self._wire.unary(PIN, request))

    async def unpin(self, point: PointRef) -> Point:
        """Pins POINT no longer; one that was not stays as it is."""
        return point_of(await self._wire.unary(UNPIN, point_pb2.UnpinRequest(point=ref(point, "point"))))
