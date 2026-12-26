"""A tunnel says halves: each direction ends by itself, as on a TCP connection, so what is sent after the machine's
end ended its own still reaches it."""

from __future__ import annotations

import asyncio
from collections.abc import Iterator

import grpc

import virtax
from virtax._proto.virtax.control import inside_pb2

from .fake import serving

MiB = 1 << 20


class Heard:
    def __init__(self) -> None:
        self.halves: bool | None = None
        self.bytes = 0
        self.ended = False


def _answers_then_reads(heard: Heard) -> object:
    """A service that says "hi" and its end at once, then reads what the caller still sends until the caller ends."""

    def answering(requests: Iterator[bytes], context: grpc.ServicerContext) -> Iterator[object]:
        context.send_initial_metadata(())
        start = inside_pb2.TunnelRequest.FromString(next(requests))
        heard.halves = start.start.halves if start.start.HasField("halves") else None
        yield inside_pb2.Chunk(bytes=b"hi")
        yield inside_pb2.Chunk(ended=True)
        for raw in requests:
            piece = inside_pb2.TunnelRequest.FromString(raw).chunk
            heard.bytes += len(piece.bytes)
            if piece.ended:
                heard.ended = True
                return

    return answering


def _older() -> object:
    """A control of a build before halves: "hi", and the tunnel is over."""

    def answering(requests: Iterator[bytes], context: grpc.ServicerContext) -> Iterator[object]:
        context.send_initial_metadata(())
        next(requests)
        yield inside_pb2.Chunk(bytes=b"hi")

    return answering


def test_a_tunnel_sends_on_after_the_machine_s_end_ended_its_own() -> None:
    heard = Heard()
    with serving() as (fake, at), virtax.Client(at) as client:
        fake.both_ways("virtax.control.inside.Inside/Tunnel", _answers_then_reads(heard))  # type: ignore[arg-type]
        with client.inside.tunnel("mch_1", port=9000) as tunnel:
            assert list(tunnel) == [virtax.Chunk(bytes=b"hi")]
            tunnel.send(virtax.Chunk(bytes=b"\x07" * MiB))
            tunnel.end()
    assert heard.halves is True
    assert heard.ended
    assert heard.bytes == MiB


def test_asyncio_a_tunnel_sends_on_after_the_machine_s_end_ended_its_own() -> None:
    heard = Heard()

    async def run() -> None:
        with serving() as (fake, at):
            fake.both_ways("virtax.control.inside.Inside/Tunnel", _answers_then_reads(heard))  # type: ignore[arg-type]
            async with virtax.AsyncClient(at) as client, await client.inside.tunnel("mch_1", port=9000) as tunnel:
                assert [chunk async for chunk in tunnel] == [virtax.Chunk(bytes=b"hi")]
                await tunnel.send(virtax.Chunk(bytes=b"\x07" * MiB))
                await tunnel.end()

    asyncio.run(run())
    assert heard.ended
    assert heard.bytes == MiB


def test_a_tunnel_through_an_older_control_ends_with_its_call() -> None:
    with serving() as (fake, at), virtax.Client(at) as client:
        fake.both_ways("virtax.control.inside.Inside/Tunnel", _older())  # type: ignore[arg-type]
        with client.inside.tunnel("mch_1", port=9001) as tunnel:
            assert list(tunnel) == [virtax.Chunk(bytes=b"hi")]
            tunnel.send(virtax.Chunk(bytes=b"after the end"))
            tunnel.end()
