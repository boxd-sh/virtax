"""The zones of DNS the cluster answers for: client.zone."""

from __future__ import annotations

import builtins
from collections.abc import Mapping, Sequence
from datetime import timedelta

from virtax import _given
from virtax._common import describe, matching, ref
from virtax._convert import decode, given
from virtax._proto.virtax.cluster import ingress_pb2
from virtax._proto.virtax.control import zone_pb2
from virtax._types.zone import RecordKind, Zone

from ._wire import AsyncWire, Method

_ZONE = "virtax.control.zone.Zone"
CREATE = Method(_ZONE, "Create", zone_pb2.CreateRequest, ingress_pb2.Zone)
GET = Method(_ZONE, "Get", zone_pb2.GetRequest, ingress_pb2.Zone)
LIST = Method(_ZONE, "List", zone_pb2.ListRequest, zone_pb2.ListAnswer)
UPDATE = Method(_ZONE, "Update", zone_pb2.UpdateRequest, ingress_pb2.Zone)
SET = Method(_ZONE, "Set", zone_pb2.SetRequest, ingress_pb2.Zone)
UNSET = Method(_ZONE, "Unset", zone_pb2.UnsetRequest, ingress_pb2.Zone)
REMOVE = Method(_ZONE, "Remove", zone_pb2.RemoveRequest, zone_pb2.RemoveAnswer)

ZoneRef = Zone | str
"""A zone, as the SDK gave it or by its id."""

KEPT = timedelta(minutes=5)
"""The time to live of a record set without one, as vx zone set gives it."""


class AsyncZones:
    """The zones of DNS the cluster answers for: each a name, with every name under it."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def create(
        self,
        domain: str,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> Zone:
        """The cluster answers DNS for DOMAIN and every name under it."""
        request = zone_pb2.CreateRequest(domain=_given.text("domain", domain))
        describe(request.described, name, labels, tags)
        return decode(Zone, await self._wire.unary(CREATE, request))

    async def get(self, zone: ZoneRef) -> Zone:
        """One zone with its records, as this node's repository has it."""
        return decode(Zone, await self._wire.unary(GET, zone_pb2.GetRequest(zone=ref(zone, "zone"))))

    async def list(
        self,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> builtins.list[Zone]:
        """Every zone; fewer when the request narrows the list to those of this very name, every one of these labels
        and every one of these tags."""
        request = zone_pb2.ListRequest()
        matching(request.matching, name, labels, tags)
        answer = await self._wire.unary(LIST, request)
        return [decode(Zone, one) for one in answer.zones]

    async def update(
        self,
        zone: ZoneRef,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> Zone:
        """ZONE's name, labels or tags, each as given; what is not given stays as it is."""
        request = zone_pb2.UpdateRequest(zone=ref(zone, "zone"))
        describe(request.described, name, labels, tags)
        return decode(Zone, await self._wire.unary(UPDATE, request))

    async def set(
        self,
        zone: ZoneRef,
        *,
        name: str,
        kind: RecordKind,
        values: Sequence[str],
        ttl: timedelta = KEPT,
    ) -> Zone:
        """ZONE has this record of the caller's, in place of any of the same name and kind. A record has at least one
        value and a time to live of at least one second; without one it has 5 minutes, as vx zone set gives it."""
        request = zone_pb2.SetRequest(zone=ref(zone, "zone"), name=_given.text("name", name))
        given(request, "kind", "kind", RecordKind, kind)
        given(request, "values", "values", tuple[str, ...], values)
        given(request, "ttl", "ttl", timedelta, ttl, "seconds")
        return decode(Zone, await self._wire.unary(SET, request))

    async def unset(self, zone: ZoneRef, *, name: str, kind: RecordKind) -> Zone:
        """ZONE no longer has the caller's record of this name and kind."""
        request = zone_pb2.UnsetRequest(zone=ref(zone, "zone"), name=_given.text("name", name))
        given(request, "kind", "kind", RecordKind, kind)
        return decode(Zone, await self._wire.unary(UNSET, request))

    async def remove(self, zone: ZoneRef) -> str:
        """The cluster no longer answers for ZONE. Answers the id of the zone removed."""
        answer = await self._wire.unary(REMOVE, zone_pb2.RemoveRequest(zone=ref(zone, "zone")))
        return answer.removed
