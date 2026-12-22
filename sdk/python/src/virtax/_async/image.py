"""Boot disks made and waited for in one call: client.image."""

from __future__ import annotations

from collections.abc import Mapping, Sequence

from virtax._common import ref
from virtax._failures import NeverReady, NoSuchDevice, PointFailed, raised
from virtax._ids import DiskId
from virtax._types.disk import Architecture, Disk
from virtax._types.machine import FromEfi, FromOci, FromPoint
from virtax._types.point import Point
from virtax._types.secret import SecretRef

from ._wire import AsyncWire
from .disk import AsyncDisks
from .point import AsyncPoints


def _made(disk: Disk) -> Disk:
    if disk.failed is not None:
        raise raised(NeverReady(disk=disk.id, why=disk.failed), "the disk could not be made, and never becomes ready")
    return disk


class AsyncImages:
    """Boot disks made and waited for in one call, answering what client.machine.create takes. Giving the wait up gives
    up only the wait, never the disk."""

    def __init__(self, wire: AsyncWire) -> None:
        self._disks = AsyncDisks(wire)
        self._points = AsyncPoints(wire)

    async def oci(
        self,
        image: str,
        *,
        credentials: str | tuple[str, str | SecretRef] | None = None,
        architecture: Architecture | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> FromOci:
        """A boot disk made from the OCI image IMAGE, such as docker.io/library/nginx:1.27, and waited for:
        disk.from_image then disk.ready, with `credentials` and `architecture` as from_image takes them. It answers an
        oci machine of that disk, with what the image says to run; a disk that could not be made ends it with
        NeverReady."""
        disk = await self._disks.from_image(
            image, credentials=credentials, architecture=architecture, name=name, labels=labels, tags=tags, wait=True
        )
        made = _made(disk)
        return FromOci(disk=made.id, says=made.says)

    async def efi(
        self,
        url: str,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> FromEfi:
        """A boot disk made from the raw disk image URL serves, and waited for: disk.from_url then disk.ready. It
        answers an efi machine of that disk; a disk that could not be made ends it with NeverReady."""
        disk = await self._disks.from_url(url, name=name, labels=labels, tags=tags, wait=True)
        return FromEfi(disk=_made(disk).id)

    async def point(self, point: Point | str, *, disk: Disk | DiskId | str | None = None) -> FromPoint:
        """What carries on from POINT: point.ready, then, unless `disk` is given, disk.copy of the point's boot disk and
        disk.ready. A point that can never become ready ends it with PointFailed, a copy that could not be made with
        NeverReady."""
        ready = await self._points.ready(point)
        if ready.failed is not None:
            raise raised(
                PointFailed(point=ready.id, why=ready.failed), "the point could not be kept, and never becomes ready"
            )
        if disk is not None:
            return FromPoint(point=ready.id, disk=ref(disk, "disk"))
        boot = next((one.disk for one in ready.disks if one.name == "boot"), None)
        if boot is None:
            raise raised(NoSuchDevice(name="boot"), "the point has no boot disk")
        copy = _made(await self._disks.copy(boot, wait=True))
        return FromPoint(point=ready.id, disk=copy.id)
