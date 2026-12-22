"""The SSH gateways of the cluster: client.gateway."""

from __future__ import annotations

import builtins
from collections.abc import Mapping, Sequence

from virtax import _given
from virtax._common import describe, matching, ref
from virtax._convert import decode, given
from virtax._ids import AddressBlock, MachineId, OutsideAddress
from virtax._proto.virtax.cluster import ingress_pb2
from virtax._proto.virtax.control import gateway_pb2
from virtax._types.gateway import Gateway, GatewayKey, SshKey
from virtax._types.port import PortRange

from ._wire import AsyncWire, Method
from .port import allowing, asking
from .range import RangeRef, range_name

_GATEWAY = "virtax.control.gateway.Gateway"
CREATE = Method(_GATEWAY, "Create", gateway_pb2.CreateRequest, ingress_pb2.Gateway)
GET = Method(_GATEWAY, "Get", gateway_pb2.GetRequest, ingress_pb2.Gateway)
LIST = Method(_GATEWAY, "List", gateway_pb2.ListRequest, gateway_pb2.ListAnswer)
UPDATE = Method(_GATEWAY, "Update", gateway_pb2.UpdateRequest, ingress_pb2.Gateway)
POINT = Method(_GATEWAY, "Point", gateway_pb2.PointRequest, ingress_pb2.Gateway)
ALLOW = Method(_GATEWAY, "Allow", gateway_pb2.AllowRequest, ingress_pb2.Gateway)
AUTHORIZE = Method(_GATEWAY, "Authorize", gateway_pb2.AuthorizeRequest, ingress_pb2.SshKey)
REVOKE = Method(_GATEWAY, "Revoke", gateway_pb2.RevokeRequest, gateway_pb2.RevokeAnswer)
REMOVE = Method(_GATEWAY, "Remove", gateway_pb2.RemoveRequest, gateway_pb2.RemoveAnswer)

GatewayRef = Gateway | str
"""A gateway, as the SDK gave it or by its id."""


class AsyncGateways:
    """The SSH gateways of the cluster: one TCP port of an outside address on which an ingress node speaks SSH for one
    machine."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def create(
        self,
        range: RangeRef,
        *,
        address: OutsideAddress | str | None = None,
        port: int | PortRange | None = None,
        to: MachineId | str | None = None,
        from_: Sequence[AddressBlock | str] | None = None,
        keys: Sequence[GatewayKey] | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> Gateway:
        """A new SSH gateway on a port of the range, chosen as a public port's is, with a host key of its own, pointing
        at `to`, with `keys` allowed to sign in. A gateway is never pointed at a machine whose first net is on a
        connected network (NetConnected)."""
        request = gateway_pb2.CreateRequest(range=range_name(range, "range"))
        if address is not None:
            request.address = _given.text("address", address)
        asking(request, port)
        if to is not None:
            request.to = ref(to, "to")
        allowing(request, from_)
        given(request, "keys", "keys", tuple[GatewayKey, ...], keys)
        describe(request.described, name, labels, tags)
        return decode(Gateway, await self._wire.unary(CREATE, request))

    async def get(self, gateway: GatewayRef) -> Gateway:
        """One gateway, as this node's repository has it."""
        request = gateway_pb2.GetRequest(gateway=ref(gateway, "gateway"))
        return decode(Gateway, await self._wire.unary(GET, request))

    async def list(
        self,
        *,
        range: RangeRef | None = None,
        machine: MachineId | str | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> builtins.list[Gateway]:
        """Every gateway, or those of one range, or those that point at one machine; fewer when the request narrows the
        list to those of this very name, every one of these labels and every one of these tags."""
        request = gateway_pb2.ListRequest()
        if range is not None:
            request.range = range_name(range, "range")
        if machine is not None:
            request.machine = ref(machine, "machine")
        matching(request.matching, name, labels, tags)
        answer = await self._wire.unary(LIST, request)
        return [decode(Gateway, one) for one in answer.gateways]

    async def update(
        self,
        gateway: GatewayRef,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> Gateway:
        """GATEWAY's name, labels or tags, each as given; what is not given stays as it is."""
        request = gateway_pb2.UpdateRequest(gateway=ref(gateway, "gateway"))
        describe(request.described, name, labels, tags)
        return decode(Gateway, await self._wire.unary(UPDATE, request))

    async def point(self, gateway: GatewayRef, *, to: MachineId | str | None = None) -> Gateway:
        """Clients land in `to` from now on, or nowhere when none is given; the sessions in the machine it pointed at
        are ended. The host key stays, so a client that knew the gateway still trusts it. A gateway is never pointed at
        a machine whose first net is on a connected network (NetConnected)."""
        request = gateway_pb2.PointRequest(gateway=ref(gateway, "gateway"))
        if to is not None:
            request.to = ref(to, "to")
        return decode(Gateway, await self._wire.unary(POINT, request))

    async def allow(self, gateway: GatewayRef, *, from_: Sequence[AddressBlock | str] | None = None) -> Gateway:
        """Only clients from `from_` are answered from now on, or everyone when it is not given; a session from a
        client it no longer allows is ended."""
        request = gateway_pb2.AllowRequest(gateway=ref(gateway, "gateway"))
        allowing(request, from_)
        return decode(Gateway, await self._wire.unary(ALLOW, request))

    async def authorize(
        self,
        gateway: GatewayRef,
        key: str,
        *,
        users: Sequence[str] | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> SshKey:
        """One more KEY, a public key in OpenSSH's one-line form, may sign in at GATEWAY: as one of `users` inside the
        machine, or as any user when they are not given."""
        request = gateway_pb2.AuthorizeRequest(gateway=ref(gateway, "gateway"), key=_given.text("key", key))
        given(request, "users", "users", tuple[str, ...], users)
        describe(request.described, name, labels, tags)
        return decode(SshKey, await self._wire.unary(AUTHORIZE, request))

    async def revoke(self, gateway: GatewayRef, key: SshKey | str) -> str:
        """KEY may no longer sign in at GATEWAY; the sessions it opened are ended. Answers the id of the key revoked."""
        request = gateway_pb2.RevokeRequest(gateway=ref(gateway, "gateway"), key=ref(key, "key"))
        answer = await self._wire.unary(REVOKE, request)
        return answer.revoked

    async def remove(self, gateway: GatewayRef) -> str:
        """Removes GATEWAY, with its host key and its keys; its port goes back to its range, and its sessions are
        ended. Answers the id of the gateway removed."""
        answer = await self._wire.unary(REMOVE, gateway_pb2.RemoveRequest(gateway=ref(gateway, "gateway")))
        return answer.removed
