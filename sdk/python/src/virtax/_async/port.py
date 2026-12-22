"""The public ports of the cluster: client.port."""

from __future__ import annotations

import builtins
from collections.abc import Mapping, Sequence

from google.protobuf.message import Message

from virtax import _given
from virtax._common import describe, matching, ref
from virtax._convert import decode, encode, given
from virtax._ids import AddressBlock, MachineId, OutsideAddress
from virtax._proto.virtax.cluster import ingress_pb2
from virtax._proto.virtax.control import gateway_pb2, port_pb2
from virtax._types.port import PortRange, Protocol, PublicPort, Target

from ._wire import AsyncWire, Method
from .range import RangeRef, range_name

_PORT = "virtax.control.port.Port"
ALLOCATE = Method(_PORT, "Allocate", port_pb2.AllocateRequest, ingress_pb2.PublicPort)
GET = Method(_PORT, "Get", port_pb2.GetRequest, ingress_pb2.PublicPort)
LIST = Method(_PORT, "List", port_pb2.ListRequest, port_pb2.ListAnswer)
UPDATE = Method(_PORT, "Update", port_pb2.UpdateRequest, ingress_pb2.PublicPort)
POINT = Method(_PORT, "Point", port_pb2.PointRequest, ingress_pb2.PublicPort)
ALLOW = Method(_PORT, "Allow", port_pb2.AllowRequest, ingress_pb2.PublicPort)
RELEASE = Method(_PORT, "Release", port_pb2.ReleaseRequest, port_pb2.ReleaseAnswer)

PublicPortRef = PublicPort | str
"""A public port, as the SDK gave it or by its id."""


def allowing(request: Message, from_: Sequence[AddressBlock | str] | None) -> None:
    """Who may reach a thing, by address, written into the request's from; left out, and so everyone, when None."""
    if from_ is None:
        return
    if isinstance(from_, str) or not isinstance(from_, Sequence):
        raise TypeError(f"from_ must be a list of address blocks, not {from_!r}")
    blocks = getattr(request, "from")
    blocks.SetInParent()
    blocks.blocks.extend(_given.text(f"from_[{index}]", one) for index, one in enumerate(from_))


def asking(request: port_pb2.AllocateRequest | gateway_pb2.CreateRequest, port: int | PortRange | None) -> None:
    """The port asked for, one number or a span of them, written into the request's port; left out when None."""
    if port is None:
        return
    asked = request.port
    if isinstance(port, PortRange):
        asked.ports.SetInParent()
        encode(asked.ports, port, "port.")
    else:
        asked.port = _given.uint32("port", port)


class AsyncPorts:
    """The public ports of the cluster: one port of one outside address, for one protocol, given out to a caller."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def allocate(
        self,
        range: RangeRef,
        protocol: Protocol,
        *,
        address: OutsideAddress | str | None = None,
        port: int | PortRange | None = None,
        to: Target | None = None,
        from_: Sequence[AddressBlock | str] | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> PublicPort:
        """A port of the range given out to the caller, pointing at `to`: the one number `port` names, one of the span
        it names, or any the range gives out, on `address` or any of the range's. Only callers from `from_` reach it,
        or everyone when it is not given. A port is never pointed at a net of a connected network (NetConnected)."""
        request = port_pb2.AllocateRequest(range=range_name(range, "range"))
        given(request, "protocol", "protocol", Protocol, protocol)
        if address is not None:
            request.address = _given.text("address", address)
        asking(request, port)
        given(request, "to", "to", Target, to)
        allowing(request, from_)
        describe(request.described, name, labels, tags)
        return decode(PublicPort, await self._wire.unary(ALLOCATE, request))

    async def get(self, port: PublicPortRef) -> PublicPort:
        """One public port, as this node's repository has it."""
        return decode(PublicPort, await self._wire.unary(GET, port_pb2.GetRequest(port=ref(port, "port"))))

    async def list(
        self,
        *,
        range: RangeRef | None = None,
        machine: MachineId | str | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> builtins.list[PublicPort]:
        """Every public port, or those of one range, or those that point at one machine; fewer when the request
        narrows the list to those of this very name, every one of these labels and every one of these tags."""
        request = port_pb2.ListRequest()
        if range is not None:
            request.range = range_name(range, "range")
        if machine is not None:
            request.machine = ref(machine, "machine")
        matching(request.matching, name, labels, tags)
        answer = await self._wire.unary(LIST, request)
        return [decode(PublicPort, one) for one in answer.ports]

    async def update(
        self,
        port: PublicPortRef,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> PublicPort:
        """PORT's name, labels or tags, each as given; what is not given stays as it is."""
        request = port_pb2.UpdateRequest(port=ref(port, "port"))
        describe(request.described, name, labels, tags)
        return decode(PublicPort, await self._wire.unary(UPDATE, request))

    async def point(self, port: PublicPortRef, *, to: Target | None = None) -> PublicPort:
        """What arrives at PORT goes to `to` from now on, or is dropped when none is given; the connections to where it
        pointed before are cut. A port is never pointed at a net of a connected network (NetConnected)."""
        request = port_pb2.PointRequest(port=ref(port, "port"))
        given(request, "to", "to", Target, to)
        return decode(PublicPort, await self._wire.unary(POINT, request))

    async def allow(self, port: PublicPortRef, *, from_: Sequence[AddressBlock | str] | None = None) -> PublicPort:
        """Only callers from `from_` reach PORT from now on, or everyone when it is not given; a connection from a
        caller it no longer allows is cut."""
        request = port_pb2.AllowRequest(port=ref(port, "port"))
        allowing(request, from_)
        return decode(PublicPort, await self._wire.unary(ALLOW, request))

    async def release(self, port: PublicPortRef) -> str:
        """PORT goes back to its range; the connections through it are cut. Answers the id of the port released."""
        answer = await self._wire.unary(RELEASE, port_pb2.ReleaseRequest(port=ref(port, "port")))
        return answer.released
