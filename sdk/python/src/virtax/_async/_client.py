"""The client: every service of the control API, under its own name."""

from __future__ import annotations

import os

from virtax._failures import NoApi, raised

from ._wire import AsyncWire
from .access import AsyncAccess
from .certificate import AsyncCertificates
from .cluster import AsyncCluster
from .disk import AsyncDisks
from .fs import AsyncFs
from .gateway import AsyncGateways
from .host import AsyncHosts
from .image import AsyncImages
from .inside import AsyncInside
from .issuer import AsyncIssuers
from .license import AsyncLicenses
from .machine import AsyncMachines
from .network import AsyncNetworks
from .point import AsyncPoints
from .port import AsyncPorts
from .range import AsyncRanges
from .registry import AsyncRegistryCredentials
from .secret import AsyncSecrets
from .services import AsyncGuestServices, AsyncHostServices
from .usage_reports import AsyncUsageReports
from .zone import AsyncZones

API = "VIRTAX_API"
KEY = "VIRTAX_API_KEY"


def _variable(name: str) -> str | None:
    value = os.environ.get(name)
    return value if value else None


class AsyncClient:
    """A client of the control API, for asyncio.

    `api` is the cluster's own name or a control node's address, where the client reaches every control node and
    follows the leader; or https:// and the name of the API as the outside reaches it, used as one endpoint with
    nothing to follow. `proof` is an API key's secret or a session's token, which every call carries. Either that is
    not given is read where vx reads it: the API from VIRTAX_API and the proof from VIRTAX_API_KEY, each only when it
    is set and not empty. With no API given or set the client is refused at once, Invalid, and calls nothing.

    Nothing is called until the first call, which reaches the cluster; `async with` closes the client at its end, as
    `aclose` does. A call refused because no control node is leading right now is made again for up to ten seconds
    before it fails: such a call changed nothing."""

    def __init__(self, api: str | None = None, *, proof: str | None = None) -> None:
        reached = api if api is not None else _variable(API)
        if reached is None:
            raise raised(NoApi(), f"no API was given, and {API} is not set")
        self._wire = AsyncWire(reached, proof if proof is not None else _variable(KEY))
        self.cluster = AsyncCluster(self._wire)
        """The cluster itself: its nodes, its leader, its events, the rules and build it runs, and what it has."""
        self.network = AsyncNetworks(self._wire)
        """The networks of the cluster."""
        self.disk = AsyncDisks(self._wire)
        """The disks of the cluster."""
        self.machine = AsyncMachines(self._wire)
        """The machines of the cluster."""
        self.point = AsyncPoints(self._wire)
        """The points the cluster keeps of machines."""
        self.range = AsyncRanges(self._wire)
        """The ranges of outside addresses the cluster's configuration gives."""
        self.port = AsyncPorts(self._wire)
        """The public ports of the cluster."""
        self.host = AsyncHosts(self._wire)
        """The hosts the cluster serves names in DNS at."""
        self.zone = AsyncZones(self._wire)
        """The zones of DNS the cluster answers for."""
        self.issuer = AsyncIssuers(self._wire)
        """The issuers of certificates the configuration names."""
        self.certificate = AsyncCertificates(self._wire)
        """The certificates of the cluster."""
        self.secret = AsyncSecrets(self._wire)
        """The secrets of the cluster, in stores."""
        self.registry_credential = AsyncRegistryCredentials(self._wire)
        """The credentials the cluster signs in to registries with."""
        self.access = AsyncAccess(self._wire)
        """Who calls, and how: signing in, sessions and API keys."""
        self.inside = AsyncInside(self._wire)
        """What runs inside a machine: commands, logs, tunnels and the guest's services."""
        self.fs = AsyncFs(self._wire)
        """The files of a machine."""
        self.gateway = AsyncGateways(self._wire)
        """The SSH gateways of the cluster."""
        self.host_service = AsyncHostServices(self._wire)
        """The services the configuration runs on the hosts."""
        self.guest_service = AsyncGuestServices(self._wire)
        """The services the configuration offers inside machines."""
        self.license = AsyncLicenses(self._wire)
        """The cluster's license."""
        self.usage_reports = AsyncUsageReports(self._wire)
        """The usage reports the cluster sends."""
        self.image = AsyncImages(self._wire)
        """Boot disks made and waited for in one call, answering what client.machine.create takes."""

    @property
    def api(self) -> str:
        """The API this client calls."""
        return self._wire.api

    async def aclose(self) -> None:
        """Closes the client: its connections are ended, and a call made after fails Closed."""
        await self._wire.close()

    async def __aenter__(self) -> AsyncClient:
        return self

    async def __aexit__(self, *_: object) -> None:
        await self.aclose()

    def __repr__(self) -> str:
        return f"{type(self).__name__}({self._wire.api!r})"
