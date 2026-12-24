"""What a program says to a command that is already over, more input, the end of its input, a signal or a resize, is
let fall without a failure, at whatever moment: what the command wrote and how it ended are read whole afterwards.
The API here ends the call as control does, the moment the command is over, whatever the client still sends."""

from __future__ import annotations

import asyncio
import contextlib
from collections.abc import Iterator
from typing import Any

import grpc
import pytest

import virtax
from virtax._proto.virtax.control import inside_pb2

from .fake import serving

EXEC = "virtax.control.inside.Inside/Exec"


def _over(output: bytes, pieces: int = 1) -> object:
    """An Exec that writes OUTPUT in PIECES and exits 0 as soon as it is asked, reading only its start."""

    def answering(requests: Iterator[bytes], context: grpc.ServicerContext) -> Iterator[inside_pb2.Written]:
        next(requests)
        size = max(1, len(output) // pieces)
        for at in range(0, len(output), size):
            yield inside_pb2.Written(output=output[at : at + size])
        yield inside_pb2.Written(exited=inside_pb2.Exited(code=0))

    return answering


def _read(said: list[virtax.Written]) -> tuple[bytes, list[virtax.Written]]:
    output = b"".join(one.bytes for one in said if isinstance(one, virtax.Output))
    return output, [one for one in said if not isinstance(one, virtax.Output)]


def test_asyncio_what_is_said_to_a_command_that_is_over_is_let_fall() -> None:
    async def run() -> None:
        with serving() as (fake, at):
            fake.both_ways(EXEC, _over(b"over\n"))  # type: ignore[arg-type]
            async with virtax.AsyncClient(at) as client:
                for said_after in ("end", "send", "signal", "resize"):
                    async with await client.inside.exec("mch_1", ["uname"]) as command:
                        await asyncio.sleep(0.2)
                        match said_after:
                            case "end":
                                await command.end()
                            case "send":
                                await command.send(virtax.Chunk(bytes=b"more"))
                            case "signal":
                                await command.send(virtax.Signal(signal="term"))
                            case "resize":
                                await command.send(virtax.Resize(columns=80, rows=24))
                        await command.end()
                        await command.end()
                        output, rest = _read([one async for one in command])
                        assert (said_after, output, rest) == (said_after, b"over\n", [virtax.Exited(code=0)])

    asyncio.run(run())


def test_asyncio_a_write_racing_the_end_never_loses_what_came() -> None:
    whole = bytes(range(256)) * 4096

    async def run() -> None:
        with serving() as (fake, at):
            fake.both_ways(EXEC, _over(whole, pieces=16))  # type: ignore[arg-type]
            async with virtax.AsyncClient(at) as client:
                for _ in range(30):
                    async with await client.inside.exec("mch_1", ["head", "-c", "1048576"]) as command:

                        async def typing() -> None:
                            for _ in range(200):
                                await command.send(virtax.Chunk(bytes=b"y\n"))
                                await asyncio.sleep(0)
                            await command.end()

                        typed = asyncio.ensure_future(typing())
                        output, rest = _read([one async for one in command])
                        await typed
                        assert (len(output), rest) == (len(whole), [virtax.Exited(code=0)])
                        assert output == whole

    asyncio.run(run())


def test_blocking_what_is_said_to_a_command_that_is_over_is_let_fall() -> None:
    import time

    with serving() as (fake, at), virtax.Client(at) as client:
        fake.both_ways(EXEC, _over(b"over\n"))  # type: ignore[arg-type]
        for said_after in ("end", "send", "signal", "resize"):
            with client.inside.exec("mch_1", ["uname"]) as command:
                time.sleep(0.2)
                match said_after:
                    case "end":
                        command.end()
                    case "send":
                        command.send(virtax.Chunk(bytes=b"more"))
                    case "signal":
                        command.send(virtax.Signal(signal="term"))
                    case "resize":
                        command.send(virtax.Resize(columns=80, rows=24))
                command.end()
                output, rest = _read(list(command))
                assert (said_after, output, rest) == (said_after, b"over\n", [virtax.Exited(code=0)])


def test_blocking_a_write_racing_the_end_never_loses_what_came() -> None:
    import threading

    whole = bytes(range(256)) * 4096
    with serving() as (fake, at), virtax.Client(at) as client:
        fake.both_ways(EXEC, _over(whole, pieces=16))  # type: ignore[arg-type]
        for _ in range(30):
            with client.inside.exec("mch_1", ["head", "-c", "1048576"]) as command:

                def typing() -> None:
                    for _ in range(200):
                        command.send(virtax.Chunk(bytes=b"y\n"))
                    command.end()

                typed = threading.Thread(target=typing)
                typed.start()
                output, rest = _read(list(command))
                typed.join()
                assert (len(output), rest) == (len(whole), [virtax.Exited(code=0)])
                assert output == whole


def test_the_parts_of_grpc_aio_a_send_reaches_are_there() -> None:
    """The asyncio client sends each message to the call itself (virtax._io.aio.Duplex): a grpcio that names these
    otherwise fails here, not in a program."""
    import grpc.aio
    from grpc._cython import cygrpc  # type: ignore[attr-defined]

    async def run() -> None:
        channel = grpc.aio.insecure_channel("127.0.0.1:9")
        call: Any = channel.stream_stream("/a.B/C")()
        try:
            for name in ("_cython_call", "_metadata_sent", "_request_serializer", "_done_writing_flag"):
                assert hasattr(call, name), name
            assert hasattr(call._cython_call, "send_serialized_message")
            assert issubclass(cygrpc.ExecuteBatchError, cygrpc.InternalError)
        finally:
            call.cancel()
            await channel.close()

    asyncio.run(run())


def test_a_call_without_those_parts_or_with_them_in_another_shape_is_sent_to_through_public_names() -> None:
    import grpc.aio

    from virtax._io import aio

    class Over:
        """A call of a grpcio without the parts the asyncio client sends through: only its public names."""

        _cython_call = object()

        async def write(self, request: object) -> None:
            raise grpc.aio.AioRpcError(grpc.StatusCode.INTERNAL, grpc.aio.Metadata(), grpc.aio.Metadata(), "over")

        async def read(self) -> object:
            return grpc.aio.EOF

        async def done_writing(self) -> None:
            raise asyncio.InvalidStateError("over")

        def done(self) -> bool:
            return False

        def cancelled(self) -> bool:
            return False

        def cancel(self) -> None:
            pass

    assert not aio.sent_to_itself(Over())
    assert not aio.sent_to_itself(object())

    async def run() -> None:
        duplex: aio.Duplex[object, object] = aio.Duplex(Over())  # type: ignore[arg-type]
        await duplex.send(object())
        await duplex.end()
        assert await duplex.next() is None
        assert await duplex.next() is None

    asyncio.run(run())


def test_through_public_names_alone_what_is_said_after_the_end_is_let_fall_and_what_came_is_kept(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from virtax._io import aio

    monkeypatch.setattr(aio, "sent_to_itself", lambda call: False)
    test_asyncio_what_is_said_to_a_command_that_is_over_is_let_fall()
    whole = bytes(range(256)) * 4096

    async def run() -> None:
        with serving() as (fake, at):
            fake.both_ways(EXEC, _over(whole, pieces=16))  # type: ignore[arg-type]
            async with virtax.AsyncClient(at) as client:
                for _ in range(30):
                    async with await client.inside.exec("mch_1", ["head", "-c", "1048576"]) as command:

                        async def typing() -> None:
                            for _ in range(200):
                                await command.send(virtax.Chunk(bytes=b"y\n"))
                                await asyncio.sleep(0)
                            await command.end()

                        typed = asyncio.ensure_future(typing())
                        said: list[virtax.Written] = []
                        with contextlib.suppress(virtax.Unavailable):
                            said.extend([one async for one in command])
                        await typed
                        output, rest = _read(said)
                        # What came is kept: all of it with the exit, or, at worst, all that came before a write
                        # ended the call.
                        assert whole.startswith(output)
                        assert rest in ([virtax.Exited(code=0)], [])

    asyncio.run(run())


def test_a_grpcio_without_the_failure_a_refused_send_raises_is_sent_to_through_public_names(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from virtax._io import aio

    monkeypatch.setattr(aio, "cygrpc", None)
    monkeypatch.setattr(aio, "_REFUSED_SEND", ())

    async def run() -> None:
        channel = grpc.aio.insecure_channel("127.0.0.1:9")
        call: Any = channel.stream_stream("/a.B/C")()
        try:
            assert not aio.sent_to_itself(call)
        finally:
            call.cancel()
            await channel.close()

    asyncio.run(run())
    test_asyncio_what_is_said_to_a_command_that_is_over_is_let_fall()


def _many(count: int) -> object:
    """An Exec that writes COUNT lines and exits, reading only its start."""

    def answering(requests: Iterator[bytes], context: grpc.ServicerContext) -> Iterator[inside_pb2.Written]:
        next(requests)
        for _ in range(count):
            yield inside_pb2.Written(output=b"line\n")
        yield inside_pb2.Written(exited=inside_pb2.Exited(code=0))

    return answering


def test_through_public_names_a_program_that_leaves_a_call_unread_ends_at_once(monkeypatch: pytest.MonkeyPatch) -> None:
    import threading

    from virtax._io import aio

    monkeypatch.setattr(aio, "sent_to_itself", lambda call: False)

    with serving() as (fake, at):
        fake.both_ways(EXEC, _many(500))  # type: ignore[arg-type]

        async def main() -> None:
            client = virtax.AsyncClient(at)
            command = await client.inside.exec("mch_1", ["yes"])
            await command.__anext__()
            await asyncio.sleep(0.3)

        ended = threading.Event()

        def run() -> None:
            asyncio.run(main())
            ended.set()

        threading.Thread(target=run, daemon=True).start()
        assert ended.wait(1 + 0.3), "asyncio.run did not return once the program ended"


def test_the_readers_last_item_is_put_without_waiting_when_nobody_reads() -> None:
    from virtax._io import aio

    async def run() -> None:
        into: asyncio.Queue[object] = asyncio.Queue(2)
        into.put_nowait("first")
        into.put_nowait("second")
        aio._put_last(into, "last")
        assert [into.get_nowait(), into.get_nowait()] == ["second", "last"]
        aio._put_last(into, "alone")
        assert into.get_nowait() == "alone"

    asyncio.run(run())
