"""The services the configuration runs on the hosts and offers inside machines: client.host_service and
client.guest_service."""

from __future__ import annotations

import builtins
import json

from virtax import _given
from virtax._convert import decode
from virtax._ids import ImageName, MachineAddress, ServiceName, StoreId
from virtax._proto.virtax.cluster import services_pb2
from virtax._proto.virtax.control import guest_service_pb2, host_service_pb2
from virtax._types.secret import SecretRef
from virtax._types.services import GuestService, HostService

from ._wire import AsyncWire, Method

_HOST = "virtax.control.host_service.HostService"
HOST_GET = Method(_HOST, "Get", host_service_pb2.GetRequest, services_pb2.HostService)
HOST_LIST = Method(_HOST, "List", host_service_pb2.ListRequest, host_service_pb2.ListAnswer)

_GUEST = "virtax.control.guest_service.GuestService"
GUEST_GET = Method(_GUEST, "Get", guest_service_pb2.GetRequest, services_pb2.GuestService)
GUEST_LIST = Method(_GUEST, "List", guest_service_pb2.ListRequest, guest_service_pb2.ListAnswer)


def _variable(value: services_pb2.HostService.Variable) -> str | SecretRef:
    if value.WhichOneof("value") == "secret":
        return SecretRef(store=StoreId(value.secret.store), name=value.secret.name)
    return value.text


def _host_service(message: services_pb2.HostService) -> HostService:
    """A host service read from the wire, its config, which the wire carries as JSON text, parsed."""
    return HostService(
        name=ServiceName(message.name),
        at=MachineAddress(message.at),
        image=ImageName(message.image),
        command=tuple(message.command),
        args=tuple(message.args),
        config=json.loads(message.config) if message.HasField("config") else None,
        variables={name: _variable(value) for name, value in message.variables.items()},
    )


class AsyncHostServices:
    """The services the configuration runs on the hosts."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def get(self, service: ServiceName | str) -> HostService:
        """One host service, as the configuration has it."""
        request = host_service_pb2.GetRequest(service=_given.text("service", service))
        return _host_service(await self._wire.unary(HOST_GET, request))

    async def list(self) -> builtins.list[HostService]:
        """Every host service in the configuration."""
        answer = await self._wire.unary(HOST_LIST, host_service_pb2.ListRequest())
        return [_host_service(one) for one in answer.host_services]


class AsyncGuestServices:
    """The services the configuration offers inside machines."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def get(self, service: ServiceName | str) -> GuestService:
        """One guest service, as the configuration has it."""
        request = guest_service_pb2.GetRequest(service=_given.text("service", service))
        return decode(GuestService, await self._wire.unary(GUEST_GET, request))

    async def list(self) -> builtins.list[GuestService]:
        """Every guest service a machine can be given."""
        answer = await self._wire.unary(GUEST_LIST, guest_service_pb2.ListRequest())
        return [decode(GuestService, one) for one in answer.guest_services]
