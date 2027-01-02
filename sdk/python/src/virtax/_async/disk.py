"""The disks of the cluster: client.disk."""

from __future__ import annotations

import builtins
from collections.abc import Mapping, Sequence
from datetime import timedelta

from virtax import _given
from virtax._bound import Bound
from virtax._common import describe, matching, ref, refs
from virtax._convert import decode, given
from virtax._ids import NodeName
from virtax._proto.virtax.control import disk_pb2
from virtax._proto.virtax.machine import model_pb2
from virtax._types.disk import Architecture, Disk
from virtax._types.secret import SecretRef

from ._wire import AsyncWire, Method

_DISK = "virtax.control.disk.Disk"
CREATE = Method(_DISK, "Create", disk_pb2.CreateRequest, model_pb2.Disk)
FROM_IMAGE = Method(_DISK, "FromImage", disk_pb2.FromImageRequest, model_pb2.Disk)
FROM_URL = Method(_DISK, "FromUrl", disk_pb2.FromUrlRequest, model_pb2.Disk)
COPY = Method(_DISK, "Copy", disk_pb2.CopyRequest, model_pb2.Disk)
GROW = Method(_DISK, "Grow", disk_pb2.GrowRequest, model_pb2.Disk)
GET = Method(_DISK, "Get", disk_pb2.GetRequest, model_pb2.Disk)
LIST = Method(_DISK, "List", disk_pb2.ListRequest, disk_pb2.ListAnswer)
UPDATE = Method(_DISK, "Update", disk_pb2.UpdateRequest, model_pb2.Disk)
READY = Method(_DISK, "Ready", disk_pb2.ReadyRequest, model_pb2.Disk, waits=True)
REMOVE = Method(_DISK, "Remove", disk_pb2.RemoveRequest, disk_pb2.RemoveAnswer)
PIN = Method(_DISK, "Pin", disk_pb2.PinRequest, model_pb2.Disk)
UNPIN = Method(_DISK, "Unpin", disk_pb2.UnpinRequest, model_pb2.Disk)

DiskRef = Disk | str
"""A disk, as the SDK gave it or by its id."""


class AsyncDisks:
    """The disks of the cluster.

    A call that makes a disk answers at once with a disk that is not ready yet; given `wait=True` it answers once the
    disk is ready, or could not be made (its `failed` says why), through `ready`: two calls. With `wait=True`, a
    `timeout` gives the wait up with TimeoutError once that time has passed since the call was made; the disk goes on
    being made, and only the wait ends. A timeout without `wait=True` is refused (ValueError), before anything is
    sent."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def _made(self, disk: Disk, wait: bool, bound: Bound) -> Disk:
        return await self._ready(disk.id, bound) if wait else disk

    async def _ready(self, disk: str, bound: Bound) -> Disk:
        request = disk_pb2.ReadyRequest(disk=disk)
        if bound.left() is not None:
            now = decode(Disk, await self._wire.unary(GET, disk_pb2.GetRequest(disk=disk)))
            if now.ready or now.failed is not None:
                return now
        return decode(Disk, await self._wire.unary(READY, request, bound))

    async def create(
        self,
        size: int,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
        wait: bool = False,
        timeout: timedelta | None = None,
    ) -> Disk:
        """A new disk of SIZE bytes that holds an empty ext4 file system; it is ready when the file system has been
        made. A size of nothing is refused as one that was not given."""
        request = disk_pb2.CreateRequest(size=_given.uint64("size", size))
        describe(request.described, name, labels, tags)
        bound = Bound.waited(timeout, wait)
        return await self._made(decode(Disk, await self._wire.unary(CREATE, request)), wait, bound)

    async def from_image(
        self,
        image: str,
        *,
        credentials: str | tuple[str, str | SecretRef] | None = None,
        architecture: Architecture | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
        wait: bool = False,
        timeout: timedelta | None = None,
    ) -> Disk:
        """A new disk that shares the layer made from the OCI image IMAGE, such as docker.io/library/nginx:1.27, and
        writes to a layer of its own; it answers at once, and the disk is ready when the image has been turned into a
        block. The image is fetched and turned into a block once, however many disks are made from it.

        `credentials` signs in to the image's registry: the id of a registry credential (or the credential itself),
        which has to be for the image's registry, or a user and a password (a str, or a secret) for this one image.
        `architecture` says which of the image's variants the disk is made of; when not given, the cluster's own
        choice. An image with no variant of that architecture is not turned into a block: the disk fails."""
        return await self._from_image(
            image,
            credentials=credentials,
            architecture=architecture,
            name=name,
            labels=labels,
            tags=tags,
            wait=wait,
            bound=Bound.waited(timeout, wait),
        )

    async def _from_image(
        self,
        image: str,
        *,
        credentials: str | tuple[str, str | SecretRef] | None,
        architecture: Architecture | None,
        name: str | None,
        labels: Mapping[str, str] | None,
        tags: Sequence[str] | None,
        wait: bool,
        bound: Bound,
    ) -> Disk:
        request = disk_pb2.FromImageRequest(image=_given.text("image", image))
        if isinstance(credentials, tuple):
            username, password = credentials
            request.credentials.username = _given.text("credentials username", username)
            if isinstance(password, SecretRef):
                request.credentials.secret.store = password.store
                request.credentials.secret.name = password.name
            else:
                request.credentials.text = _given.text("credentials password", password)
        elif credentials is not None:
            request.credential = ref(credentials, "credentials")
        given(request, "architecture", "architecture", Architecture, architecture)
        describe(request.described, name, labels, tags)
        return await self._made(decode(Disk, await self._wire.unary(FROM_IMAGE, request)), wait, bound)

    async def from_url(
        self,
        url: str,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
        wait: bool = False,
        timeout: timedelta | None = None,
    ) -> Disk:
        """A new disk that holds, byte for byte, the raw disk image URL serves; it answers at once, and the disk is
        ready when all of it has arrived. It is fetched only from a public address."""
        return await self._from_url(
            url, name=name, labels=labels, tags=tags, wait=wait, bound=Bound.waited(timeout, wait)
        )

    async def _from_url(
        self,
        url: str,
        *,
        name: str | None,
        labels: Mapping[str, str] | None,
        tags: Sequence[str] | None,
        wait: bool,
        bound: Bound,
    ) -> Disk:
        request = disk_pb2.FromUrlRequest(url=_given.text("url", url))
        describe(request.described, name, labels, tags)
        return await self._made(decode(Disk, await self._wire.unary(FROM_URL, request)), wait, bound)

    async def copy(
        self,
        disk: DiskRef,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
        wait: bool = False,
        timeout: timedelta | None = None,
    ) -> Disk:
        """A copy of DISK, which shares what the disk holds and writes to a layer of its own; it answers at once with
        a copy that is not ready yet.

        For a disk that a running machine has open, the copy's instant is the one at which that machine's worker marks
        the disk, a moment after the call and before the copy is ready: everything the machine had written before the
        call is in the copy, nothing it writes once the copy is ready is, and what it writes in the moment between may
        be in it or not. A caller who must know what a copy holds keeps the machine from writing to the disk until the
        copy is ready: `wait=True`, or client.disk.ready."""
        return await self._copy(disk, name=name, labels=labels, tags=tags, wait=wait, bound=Bound.waited(timeout, wait))

    async def _copy(
        self,
        disk: DiskRef,
        *,
        name: str | None,
        labels: Mapping[str, str] | None,
        tags: Sequence[str] | None,
        wait: bool,
        bound: Bound,
    ) -> Disk:
        request = disk_pb2.CopyRequest(disk=ref(disk, "disk"))
        describe(request.described, name, labels, tags)
        return await self._made(decode(Disk, await self._wire.unary(COPY, request)), wait, bound)

    async def grow(self, disk: DiskRef, size: int) -> Disk:
        """DISK made SIZE bytes large, which is more than it is; a disk never shrinks."""
        request = disk_pb2.GrowRequest(disk=ref(disk, "disk"), size=_given.uint64("size", size))
        return decode(Disk, await self._wire.unary(GROW, request))

    async def get(self, disk: DiskRef) -> Disk:
        """One disk, as this node's repository has it."""
        return decode(Disk, await self._wire.unary(GET, disk_pb2.GetRequest(disk=ref(disk, "disk"))))

    async def list(
        self,
        *,
        frozen: bool | None = None,
        unused: bool | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> builtins.list[Disk]:
        """Every disk; fewer when the request narrows the list: to the frozen ones or the others, to those no machine
        has as a block, and to those of this very name, every one of these labels and every one of these tags."""
        request = disk_pb2.ListRequest()
        if frozen is not None:
            request.frozen = _given.flag("frozen", frozen)
        if unused is not None:
            request.unused = _given.flag("unused", unused)
        matching(request.matching, name, labels, tags)
        answer = await self._wire.unary(LIST, request)
        return [decode(Disk, one) for one in answer.disks]

    async def update(
        self,
        disk: DiskRef,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> Disk:
        """DISK's name, labels or tags, each as given; what is not given stays as it is."""
        request = disk_pb2.UpdateRequest(disk=ref(disk, "disk"))
        describe(request.described, name, labels, tags)
        return decode(Disk, await self._wire.unary(UPDATE, request))

    async def ready(self, disk: DiskRef, *, timeout: timedelta | None = None) -> Disk:
        """DISK once it is ready or could not be made, however long that takes; given `timeout`, the wait is given up
        with TimeoutError once that time has passed, the disk read at least once. Only the wait ends: the disk goes on
        being made."""
        return await self._ready(ref(disk, "disk"), Bound(timeout))

    async def remove(self, disk: DiskRef) -> str:
        """Removes a disk no machine has as a block and no point holds; what it shares with other disks stays for
        them. Answers the id of the disk removed."""
        answer = await self._wire.unary(REMOVE, disk_pb2.RemoveRequest(disk=ref(disk, "disk")))
        return answer.removed

    async def pin(self, disk: DiskRef, *, on: Sequence[NodeName | str] | None = None) -> Disk:
        """Keeps all of DISK on the own disk of every worker of its architecture, or of the workers `on` names, so that
        a machine made from it starts without reading the pool. Answers at once, with the disk as it is then: its
        `pinned` says how far the cluster has got."""
        request = disk_pb2.PinRequest(disk=ref(disk, "disk"))
        if on is not None:
            request.on.extend(refs(on, "on"))
        return decode(Disk, await self._wire.unary(PIN, request))

    async def unpin(self, disk: DiskRef) -> Disk:
        """Stops keeping DISK on every worker: each keeps what it has of it as any layer of the pool, while there is
        room. A disk that was not pinned stays as it is."""
        return decode(Disk, await self._wire.unary(UNPIN, disk_pb2.UnpinRequest(disk=ref(disk, "disk"))))
