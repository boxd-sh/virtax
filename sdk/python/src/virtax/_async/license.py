"""The cluster's license: client.license."""

from __future__ import annotations

from virtax import _given
from virtax._proto.virtax.control import license_pb2
from virtax._types.license import LicenseSeen, read_license_seen

from ._wire import AsyncWire, Method

_LICENSE = "virtax.control.license.License"
INSTALL = Method(_LICENSE, "Install", license_pb2.InstallRequest, license_pb2.LicenseSeen)
GET = Method(_LICENSE, "Get", license_pb2.GetRequest, license_pb2.LicenseSeen)
REMOVE = Method(_LICENSE, "Remove", license_pb2.RemoveRequest, license_pb2.LicenseSeen)


class AsyncLicenses:
    """The cluster's license."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def install(self, text: str) -> LicenseSeen:
        """Proposes that TEXT is the cluster's license, in place of the one it had, and answers how the cluster stands
        with it. The control node that is asked checks the text first, with its own build's keys and the cluster's id,
        and proposes nothing for a text it does not take (NotTaken). A license that has expired is installed like any
        other, and stands as expired."""
        request = license_pb2.InstallRequest(text=_given.text("text", text))
        return read_license_seen(await self._wire.unary(INSTALL, request))

    async def get(self) -> LicenseSeen:
        """The cluster's id, and how the cluster stands with its license today with everything the license names;
        never its text."""
        return read_license_seen(await self._wire.unary(GET, license_pb2.GetRequest()))

    async def remove(self) -> LicenseSeen:
        """Proposes that the cluster has no license from now on, and answers how the cluster stands then: with none.
        Whatever its features added goes with it: a cluster whose usage reports were off sends them again."""
        return read_license_seen(await self._wire.unary(REMOVE, license_pb2.RemoveRequest()))
