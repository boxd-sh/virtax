"""client.fs against the fake of control, whose machines hold files of their own."""

from __future__ import annotations

import asyncio
from collections.abc import AsyncIterator

import virtax
from virtax._async._wire import AsyncWire
from virtax._async._wire import Method as AsyncMethod
from virtax._proto.virtax.cluster import cluster_pb2
from virtax._proto.virtax.control import machine_pb2
from virtax._proto.virtax.machine import model_pb2
from virtax._sync._wire import Method, Wire

CREATE = Method("virtax.control.machine.Machine", "Create", machine_pb2.CreateRequest, cluster_pb2.Placed)


def _request(disk: str) -> machine_pb2.CreateRequest:
    inside = model_pb2.Inside(run=model_pb2.Run(command=["/bin/app"]))
    size = model_pb2.Size(cpus=1, memory=virtax.GiB)
    return machine_pb2.CreateRequest(start=model_pb2.Start(oci=model_pb2.FromOci(disk=disk, size=size, inside=inside)))


def running(client: virtax.Client) -> str:
    """A running oci machine of the fake's, made through the wire: client.machine is another area's."""
    disk = client.disk.create(virtax.GiB, wait=True)
    wire: Wire = client._wire
    return wire.unary(CREATE, _request(disk.id)).id


def test_write_read_stat(control: str) -> None:
    with virtax.Client(control) as client:
        machine = running(client)
        written = client.fs.write(machine, "/tmp/hello", b"hello, world", mode=0o600)
        assert (written.path, written.name, written.type, written.size, written.mode) == (
            b"/tmp/hello",
            b"hello",
            "file",
            12,
            0o600,
        )
        assert written.modified.tzinfo is not None and written.symlink is None
        said = list(client.fs.read(machine, b"/tmp/hello"))
        assert said[1:] == [virtax.Chunk(bytes=b"hello, world"), virtax.Sent(sent=12)]
        match said[0]:
            case virtax.Entry(path=path, size=size):
                assert (path, size) == (b"/tmp/hello", 12)
            case other:
                raise AssertionError(other)
        assert client.fs.stat(machine, "/tmp/hello", user="root").size == 12
        pieces = client.fs.write(machine, "/tmp/pieces", iter([b"ab", b"", b"cd"]))
        assert pieces.size == 4


def test_list_mkdir_rename_remove_realpath(control: str) -> None:
    with virtax.Client(control) as client:
        machine = running(client)
        made = client.fs.mkdir(machine, "/tmp/d", mode=0o700)
        assert (made.type, made.mode) == ("directory", 0o700)
        client.fs.write(machine, "/tmp/d/a", b"a")
        moved = client.fs.rename(machine, "/tmp/d/a", "/tmp/d/b", overwrite=False)
        assert moved.path == b"/tmp/d/b"
        assert [one.name for one in client.fs.list(machine, "/tmp/d")] == [b"b"]
        assert client.fs.remove(machine, "/tmp/d/b", recursive=False) == b"/tmp/d/b"
        assert list(client.fs.list(machine, "/tmp/d")) == []
        assert client.fs.realpath(machine, "/tmp/d") == b"/tmp/d"


def test_refusals(control: str) -> None:
    with virtax.Client(control) as client:
        machine = running(client)
        try:
            client.fs.stat(machine, b"/nothing\xff")
        except virtax.Missing as error:
            assert error.failure == virtax.NotFound(path=b"/nothing\xff")
        else:
            raise AssertionError("not refused")
        try:
            list(client.fs.read(machine, "/nothing"))
        except virtax.Missing as error:
            assert error.failure == virtax.NotFound(path=b"/nothing")
        else:
            raise AssertionError("not refused")
        for wrong in ({"mode": -1}, {"size": 1.5}):
            try:
                client.fs.write(machine, "/tmp/x", b"", **wrong)
            except (TypeError, ValueError):
                pass
            else:
                raise AssertionError(wrong)
        try:
            client.fs.write(machine, "/tmp/x", "text")  # type: ignore[arg-type]
        except TypeError:
            pass
        else:
            raise AssertionError("a str was written")


def test_asyncio_write_and_read(control: str) -> None:
    async def pieces() -> AsyncIterator[bytes]:
        yield b"over "
        yield b"asyncio"

    async def run() -> None:
        async with virtax.AsyncClient(control) as client:
            disk = await client.disk.create(virtax.GiB, wait=True)
            wire: AsyncWire = client._wire
            create = AsyncMethod(CREATE.service, CREATE.name, CREATE.request, CREATE.answer)
            machine = (await wire.unary(create, _request(disk.id))).id
            written = await client.fs.write(machine, "/tmp/a", pieces())
            assert written.size == 12
            async with await client.fs.read(machine, "/tmp/a") as read:
                said = [one async for one in read]
            assert said[1:] == [virtax.Chunk(bytes=b"over asyncio"), virtax.Sent(sent=12)]
            assert (await client.fs.stat(machine, "/tmp/a")).type == "file"

    asyncio.run(run())


def test_a_byte_order_mark_is_kept_in_a_files_contents_and_in_a_name(control: str) -> None:
    """A mark (EF BB BF) at the start of a file's contents and of a name is kept: read back as written, and a name
    that begins with one is another name than the same without it."""
    mark = b"\xef\xbb\xbf"
    with virtax.Client(control) as client:
        machine = running(client)
        client.fs.mkdir(machine, "/tmp/marked")
        client.fs.write(machine, "/tmp/marked/a.txt", b"plain")
        written = client.fs.write(machine, "/tmp/marked/\ufeffa.txt", mark + b"a,b\n")
        assert written.name == mark + b"a.txt"
        said = list(client.fs.read(machine, written.path))
        assert b"".join(one.bytes for one in said if isinstance(one, virtax.Chunk)) == mark + b"a,b\n"
        names = sorted(entry.name for entry in client.fs.list(machine, "/tmp/marked"))
        assert names == sorted([b"a.txt", mark + b"a.txt"])
