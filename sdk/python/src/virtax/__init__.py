"""The SDK for virtax: every call of the control API, once blocking (virtax.Client) and once for asyncio
(virtax.AsyncClient), under the same names.

    import virtax

    with virtax.Client() as client:
        disk = client.disk.create(4 * virtax.GiB, name="data", wait=True)
"""

# ruff: noqa: F403

from ._async._client import AsyncClient as AsyncClient
from ._async._waits import AsyncWatch as AsyncWatch
from ._async._wire import AsyncDuplex as AsyncDuplex
from ._async._wire import AsyncStream as AsyncStream
from ._async.access import AsyncAccess as AsyncAccess
from ._async.certificate import AsyncCertificates as AsyncCertificates
from ._async.cluster import AsyncCluster as AsyncCluster
from ._async.disk import AsyncDisks as AsyncDisks
from ._async.fs import AsyncFs as AsyncFs
from ._async.gateway import AsyncGateways as AsyncGateways
from ._async.host import AsyncHosts as AsyncHosts
from ._async.image import AsyncImages as AsyncImages
from ._async.inside import AsyncChunks as AsyncChunks
from ._async.inside import AsyncCommand as AsyncCommand
from ._async.inside import AsyncInside as AsyncInside
from ._async.inside import AsyncTunnel as AsyncTunnel
from ._async.issuer import AsyncIssuers as AsyncIssuers
from ._async.license import AsyncLicenses as AsyncLicenses
from ._async.machine import AsyncMachines as AsyncMachines
from ._async.network import AsyncNetworks as AsyncNetworks
from ._async.point import AsyncPoints as AsyncPoints
from ._async.port import AsyncPorts as AsyncPorts
from ._async.range import AsyncRanges as AsyncRanges
from ._async.registry import AsyncRegistryCredentials as AsyncRegistryCredentials
from ._async.secret import AsyncSecrets as AsyncSecrets
from ._async.services import AsyncGuestServices as AsyncGuestServices
from ._async.services import AsyncHostServices as AsyncHostServices
from ._async.usage_reports import AsyncUsageReports as AsyncUsageReports
from ._async.zone import AsyncZones as AsyncZones
from ._common import GiB as GiB
from ._common import MiB as MiB
from ._failures import *
from ._ids import *
from ._sync._client import Client as Client
from ._sync._waits import Watch as Watch
from ._sync._wire import Duplex as Duplex
from ._sync._wire import Stream as Stream
from ._sync.access import Access as Access
from ._sync.certificate import Certificates as Certificates
from ._sync.cluster import Cluster as Cluster
from ._sync.disk import Disks as Disks
from ._sync.fs import Fs as Fs
from ._sync.gateway import Gateways as Gateways
from ._sync.host import Hosts as Hosts
from ._sync.image import Images as Images
from ._sync.inside import Chunks as Chunks
from ._sync.inside import Command as Command
from ._sync.inside import Inside as Inside
from ._sync.inside import Tunnel as Tunnel
from ._sync.issuer import Issuers as Issuers
from ._sync.license import Licenses as Licenses
from ._sync.machine import Machines as Machines
from ._sync.network import Networks as Networks
from ._sync.point import Points as Points
from ._sync.port import Ports as Ports
from ._sync.range import Ranges as Ranges
from ._sync.registry import RegistryCredentials as RegistryCredentials
from ._sync.secret import Secrets as Secrets
from ._sync.services import GuestServices as GuestServices
from ._sync.services import HostServices as HostServices
from ._sync.usage_reports import UsageReports as UsageReports
from ._sync.zone import Zones as Zones
from ._types.access import *
from ._types.arrival import *
from ._types.certificate import *
from ._types.cluster import *
from ._types.disk import *
from ._types.fs import *
from ._types.gateway import *
from ._types.host import *
from ._types.inside import *
from ._types.issuer import *
from ._types.license import *
from ._types.machine import *
from ._types.network import *
from ._types.point import *
from ._types.port import *
from ._types.range import *
from ._types.registry import *
from ._types.secret import *
from ._types.services import *
from ._types.usage_reports import *
from ._types.zone import *
from ._version import __version__ as __version__
