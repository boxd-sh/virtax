"""A command read once more after its call has ended or broken ends at once, in the blocking client and the asyncio
one alike: what a call gave as its end or its failure, it gives again to whoever asks again, and never leaves a reader
waiting on a call that is over. Against the fake control through a relay that can cut every connection it carries."""

from __future__ import annotations

import asyncio
import contextlib
import socket
import threading
from collections.abc import Callable, Iterator
from typing import TypeVar

import pytest

import virtax
from virtax._async import _wire as asyncio_wire
from virtax._dial import dialing
from virtax._sync import _wire as blocking_wire

from .test_inside import _async_machine, running

T = TypeVar("T")

TERMINAL = virtax.Terminal(columns=80, rows=24)


class Relay:
    """A node in front of the fake control on 127.0.0.1: `cut` breaks every connection it carries, and while `away`
    it takes a connection and closes it at once, as an API that is not there."""

    def __init__(self, to: int) -> None:
        self.to = to
        self.away = False
        self.listener = socket.socket()
        self.listener.bind(("127.0.0.1", 0))
        self.listener.listen()
        self.port = int(self.listener.getsockname()[1])
        self.carried: list[socket.socket] = []
        self.lock = threading.Lock()
        threading.Thread(target=self._accept, daemon=True).start()

    def _pipe(self, source: socket.socket, sink: socket.socket) -> None:
        try:
            while data := source.recv(65536):
                sink.sendall(data)
        except OSError:
            pass
        finally:
            for one in (source, sink):
                with contextlib.suppress(OSError):
                    one.shutdown(socket.SHUT_RDWR)

    def _accept(self) -> None:
        while True:
            try:
                caller, _ = self.listener.accept()
            except OSError:
                return
            if self.away:
                caller.close()
                continue
            node = socket.create_connection(("127.0.0.1", self.to))
            with self.lock:
                self.carried += [caller, node]
            threading.Thread(target=self._pipe, args=(caller, node), daemon=True).start()
            threading.Thread(target=self._pipe, args=(node, caller), daemon=True).start()

    def cut(self) -> None:
        with self.lock:
            carried, self.carried = self.carried, []
        for one in carried:
            with contextlib.suppress(OSError):
                one.shutdown(socket.SHUT_RDWR)
            one.close()

    def close(self) -> None:
        self.listener.close()
        self.cut()


@pytest.fixture
def relay(control: str, monkeypatch: pytest.MonkeyPatch) -> Iterator[Relay]:
    """The fake control, reached through a relay; a call that cannot reach a node gives up within a second."""
    through = Relay(dialing.port)
    monkeypatch.setattr(dialing, "port", through.port)
    monkeypatch.setattr(blocking_wire, "LEADER_WAIT", 1.0)
    monkeypatch.setattr(asyncio_wire, "LEADER_WAIT", 1.0)
    try:
        yield through
    finally:
        through.close()


def within(seconds: float, work: Callable[[], T]) -> T:
    """WORK's answer or failure, done on a thread of its own; a failure of the test when it has not ended within
    SECONDS, which is what a read waiting for good on a call that is over does."""
    ended: list[tuple[bool, object]] = []

    def run() -> None:
        try:
            ended.append((True, work()))
        except BaseException as failed:
            ended.append((False, failed))

    thread = threading.Thread(target=run, daemon=True)
    thread.start()
    thread.join(seconds)
    assert ended, f"still waiting after {seconds} s on a call that is over"
    done, value = ended[0]
    if not done:
        raise value  # type: ignore[misc]
    return value  # type: ignore[return-value]


def broken(read: Callable[[], object]) -> None:
    """READ fails once as the connection lost: its call was cut."""
    with pytest.raises(virtax.Unavailable):
        within(10, read)


def ends(command: virtax.Command) -> None:
    """COMMAND, read once more, ends at once: no more of it, and no wait."""
    assert within(5, lambda: next(command, None)) is None, "a command read again after its end ends"


def joined_and_echoing(client: virtax.Client, relay: Relay, name: str) -> tuple[virtax.Command, virtax.Command]:
    machine = running(client)
    first = client.inside.exec(machine, ["sh"], as_=name, keep=True, terminal=TERMINAL)
    joined = first.join_again()
    joined.send(virtax.Chunk(bytes=b"echo here\n"))
    assert within(10, lambda: next(joined)) == virtax.Output(bytes=b"here\n")
    return first, joined


def test_a_joined_command_read_again_after_its_call_broke_ends(relay: Relay) -> None:
    with virtax.Client("127.0.0.1") as client:
        _, joined = joined_and_echoing(client, relay, "read-again-joined")
        relay.cut()
        broken(lambda: next(joined))
        ends(joined)
        ends(joined)


def test_two_threads_reading_one_joined_command_that_breaks_are_both_answered(relay: Relay) -> None:
    with virtax.Client("127.0.0.1") as client:
        _, joined = joined_and_echoing(client, relay, "read-again-two")
        got: list[object] = []

        def read() -> None:
            try:
                got.append(next(joined, None))
            except virtax.Unavailable as failed:
                got.append(failed)

        readers = [threading.Thread(target=read, daemon=True) for _ in range(2)]
        for one in readers:
            one.start()
        relay.cut()
        for one in readers:
            one.join(10)
        assert not any(one.is_alive() for one in readers), "a reader left waiting on a call that is over"
        assert len(got) == 2
        assert sum(isinstance(one, virtax.Unavailable) for one in got) <= 1, got
        ends(joined)


def test_a_command_exec_gave_read_again_after_its_call_broke_ends(relay: Relay) -> None:
    with virtax.Client("127.0.0.1") as client:
        machine = running(client)
        command = client.inside.exec(machine, ["sh"], as_="read-again-exec", keep=True, terminal=TERMINAL)
        relay.cut()
        broken(lambda: next(command))
        ends(command)


def test_the_asyncio_client_ends_a_command_read_again_after_its_call_broke(relay: Relay) -> None:
    async def run() -> None:
        async with virtax.AsyncClient("127.0.0.1") as client:
            machine = await _async_machine(client)
            first = await client.inside.exec(machine, ["sh"], as_="read-again-async", keep=True, terminal=TERMINAL)
            joined = await asyncio.wait_for(first.join_again(), 10)
            await joined.send(virtax.Chunk(bytes=b"echo here\n"))
            assert await asyncio.wait_for(joined.__anext__(), 10) == virtax.Output(bytes=b"here\n")
            relay.cut()
            with pytest.raises(virtax.Unavailable):
                await asyncio.wait_for(joined.__anext__(), 10)
            with pytest.raises(StopAsyncIteration):
                await asyncio.wait_for(joined.__anext__(), 5)

    asyncio.run(run())


def test_the_loop_around_join_again_ends_when_the_api_is_away_for_a_join(relay: Relay) -> None:
    """The loop a program writes around join_again: read until the call breaks, then join again; a join that finds
    the API away leaves the same command to be read once more, and that read must end, not wait for good."""
    with virtax.Client("127.0.0.1") as client:
        machine = running(client)
        command = client.inside.exec(machine, ["sh"], as_="read-again-loop", keep=True, terminal=TERMINAL)
        outages = 0

        def loop() -> int:
            nonlocal command, outages
            rounds = 0
            while rounds < 6:
                rounds += 1
                try:
                    for _ in command:
                        pass
                    return rounds
                except virtax.Unavailable:
                    outages += 1
                    relay.away = outages == 2
                    try:
                        command = command.join_again()
                    except virtax.Unavailable:
                        relay.away = False
                    if outages < 2:
                        threading.Timer(0.5, relay.cut).start()
            return rounds

        threading.Timer(0.5, relay.cut).start()
        rounds = within(30, loop)
        assert outages == 2, outages
        assert rounds <= 6
