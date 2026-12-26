"""Bytes a caller gives to be sent, as a file's contents or a command's input, arrive whole and in order however the
caller cut them: the SDK sends them in pieces no larger than PIECE, cutting a larger piece itself."""

from __future__ import annotations

import asyncio
import tempfile
from collections.abc import AsyncIterator, Iterator

import grpc

import virtax
from virtax._common import PIECE
from virtax._proto.virtax.control import fs_pb2, inside_pb2

from .fake import serving

MiB = virtax.MiB
WHOLE = b"a" * MiB + b"b" * (5 * MiB) + b"c" * MiB


class Seen:
    def __init__(self) -> None:
        self.pieces: list[bytes] = []

    def whole(self) -> bytes:
        assert self.pieces and all(0 < len(piece) <= PIECE for piece in self.pieces), [len(p) for p in self.pieces]
        return b"".join(self.pieces)


def _writes(seen: Seen) -> object:
    def taking(requests: Iterator[bytes], context: grpc.ServicerContext) -> fs_pb2.Entry:
        for raw in requests:
            request = fs_pb2.WriteRequest.FromString(raw)
            if request.WhichOneof("request") == "chunk":
                seen.pieces.append(request.chunk.bytes)
        return fs_pb2.Entry(size=sum(map(len, seen.pieces)))

    return taking


def test_a_write_given_a_piece_larger_than_a_message_arrives_whole() -> None:
    seen = Seen()
    with serving() as (fake, at), virtax.Client(at) as client:
        fake.sent_in("virtax.control.fs.Fs/Write", _writes(seen))  # type: ignore[arg-type]
        client.fs.write("mch_1", "/data", iter([WHOLE[:MiB], WHOLE[MiB : 6 * MiB], WHOLE[6 * MiB :]]))
    assert seen.whole() == WHOLE


def test_a_write_given_an_open_file_without_a_line_break_arrives_whole() -> None:
    seen = Seen()
    with tempfile.NamedTemporaryFile() as local:
        local.write(WHOLE)
        local.flush()
        with serving() as (fake, at), virtax.Client(at) as client, open(local.name, "rb") as given:
            fake.sent_in("virtax.control.fs.Fs/Write", _writes(seen))  # type: ignore[arg-type]
            client.fs.write("mch_1", "/data", given)
    assert seen.whole() == WHOLE


def test_asyncio_a_write_given_a_large_piece_arrives_whole() -> None:
    seen = Seen()

    async def given() -> AsyncIterator[bytes]:
        yield WHOLE[: 6 * MiB]
        yield WHOLE[6 * MiB :]

    async def run() -> None:
        with serving() as (fake, at):
            fake.sent_in("virtax.control.fs.Fs/Write", _writes(seen))  # type: ignore[arg-type]
            async with virtax.AsyncClient(at) as client:
                await client.fs.write("mch_1", "/data", given())

    asyncio.run(run())
    assert seen.whole() == WHOLE


def _input(seen: Seen, field: str) -> object:
    """A call that keeps the bytes of each message it is sent, then answers once its caller has ended its side."""

    def answering(requests: Iterator[bytes], context: grpc.ServicerContext) -> Iterator[object]:
        context.send_initial_metadata(())
        for raw in requests:
            if field == "typed":
                request = inside_pb2.ExecRequest.FromString(raw)
                if request.WhichOneof("request") == "typed" and request.typed.WhichOneof("typed") == "bytes":
                    seen.pieces.append(request.typed.bytes)
            else:
                chunk = inside_pb2.CallRequest.FromString(raw)
                # A tunnel's last piece says that what it sends has ended, and carries no bytes.
                if chunk.WhichOneof("request") == "chunk" and not chunk.chunk.ended:
                    seen.pieces.append(chunk.chunk.bytes)
        if field == "typed":
            yield inside_pb2.Written(exited=inside_pb2.Exited(code=0))

    return answering


def test_a_commands_input_larger_than_a_message_arrives_whole() -> None:
    seen = Seen()
    with serving() as (fake, at), virtax.Client(at) as client:
        fake.both_ways("virtax.control.inside.Inside/Exec", _input(seen, "typed"))  # type: ignore[arg-type]
        with client.inside.exec("mch_1", ["wc", "-c"]) as command:
            command.send(virtax.Chunk(bytes=WHOLE))
            command.end()
            assert list(command)[-1] == virtax.Exited(code=0)
    assert seen.whole() == WHOLE


def test_a_tunnel_cuts_and_a_call_sends_its_one_message_whole() -> None:
    tunneled, called = Seen(), Seen()
    with serving() as (fake, at), virtax.Client(at) as client:
        fake.both_ways("virtax.control.inside.Inside/Tunnel", _input(tunneled, "chunk"))  # type: ignore[arg-type]
        fake.both_ways("virtax.control.inside.Inside/Call", _input(called, "chunk"))  # type: ignore[arg-type]
        with client.inside.tunnel("mch_1", port=22) as tunnel:
            tunnel.send(virtax.Chunk(bytes=WHOLE))
            tunnel.end()
            assert list(tunnel) == []
        with client.inside.call("mch_1", "svc", "/a.B/C") as call:
            call.send(virtax.Chunk(bytes=b"x" * (2 * MiB)))
            call.end()
            assert list(call) == []
    assert tunneled.whole() == WHOLE
    assert [len(piece) for piece in called.pieces] == [2 * MiB]


def test_a_view_of_items_larger_than_a_byte_is_cut_by_bytes() -> None:
    import array

    from virtax._common import pieces

    items = array.array("i", range(MiB))
    sent = list(pieces(memoryview(items)))
    assert all(0 < len(piece) <= PIECE for piece in sent)
    assert b"".join(sent) == items.tobytes()
    strided = memoryview(WHOLE)[::2]
    assert b"".join(pieces(strided)) == bytes(strided)
    assert all(len(piece) <= PIECE for piece in pieces(strided))
