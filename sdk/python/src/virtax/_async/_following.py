"""The cluster's events about one machine or one node, followed for a wait from before it asks anything: the one
follower of every wait (a machine's, a drain's)."""

from __future__ import annotations

from typing import cast

from virtax._failures import Unavailable, VirtaxError
from virtax._io import aio as io
from virtax._proto.virtax.control import cluster_pb2
from virtax._types.cluster import Changed, Event, MachineMoved, read_event

from ._wire import AsyncStream, AsyncWire, Method

EVENTS = Method("virtax.control.cluster.Cluster", "Events", cluster_pb2.EventsRequest, cluster_pb2.Event)

STARTED_WITHIN = 10.0
"""How long a wait waits for its stream of events to have started, before it gives up having asked nothing."""
FOLLOWED_AGAIN = 0.25
"""How long a follower waits before it follows the events again after they ended or broke."""
READ_EVERY = 3.0
"""How often a wait reads the thing it waits on beside the events, as the TypeScript SDK does: a stream that broke
between the ask and its first event is then found out at the next read."""


class AsyncFollowing:
    """`open` starts the first stream, which has to start within ten seconds or the wait fails, TimedOut, having asked
    nothing. `next` gives the next event about the thing, or None when the thing is to be read again: nothing came
    within the time `next` was given, or the stream ended or broke and was followed again after the last event seen,
    or following it again failed this time (it is tried again at the next `next`). A thing whose id is known only
    once it is made is given afterwards, as `machine`."""

    def __init__(self, wire: AsyncWire, *, machine: str | None = None, node: str | None = None) -> None:
        self._wire = wire
        self.machine = machine
        self.node = node
        self.last: int | None = None
        self._events: AsyncStream[Event] | None = None
        self._pending: io.Pending[Event] | None = None
        self._asked: tuple[str | None, str | None] = (None, None)

    async def _follow(self, within: float) -> None:
        request = cluster_pb2.EventsRequest(follow=True)
        if self.last is not None:
            request.after = self.last
        if self.machine is not None:
            request.machine = self.machine
        if self.node is not None:
            request.node = self.node
        self._events = await self._wire.stream(EVENTS, request, read_event, within=within)
        self._pending = io.Pending(self._events)
        self._asked = (self.machine, self.node)

    async def open(self) -> None:
        await self._follow(STARTED_WITHIN)

    def _about(self, event: Event) -> bool:
        if (self.machine, self.node) == self._asked:
            return True
        if self.machine is not None:
            told = getattr(event, "machine", None) or getattr(event, "of", None)
            if isinstance(event, Changed):
                told = event.id if event.of == "machine" else None
            if told != self.machine:
                return False
        if self.node is not None:
            if isinstance(event, MachineMoved):
                return self.node in (event.from_, event.to)
            told = event.id if isinstance(event, Changed) and event.of == "node" else getattr(event, "node", None)
            if told != self.node:
                return False
        return True

    async def next(self, within: float | None = None) -> Event | None:
        """The next event about the thing, or None when the thing is to be read again."""
        if self._events is None or self._pending is None:
            await self._again()
            return None
        until = None if within is None else io.monotonic() + within
        while True:
            left = None if until is None else max(0.0, until - io.monotonic())
            try:
                got = await self._pending.next(left)
            except (StopAsyncIteration, Unavailable):
                await self._drop()
                await self._again()
                return None
            if got is io.TIMED_OUT:
                return None
            event = cast(Event, got)
            self.last = event.at
            if self._about(event):
                return event

    async def _again(self) -> None:
        """The events followed again after the last one seen; when that fails, it is tried again at the next `next`,
        and the wait goes on by reading meanwhile."""
        await io.sleep(FOLLOWED_AGAIN)
        try:
            await self._follow(STARTED_WITHIN)
        except VirtaxError:
            self._events = self._pending = None

    async def _drop(self) -> None:
        if self._pending is not None:
            self._pending.cancel()
        if self._events is not None:
            await self._events.aclose()
        self._events = self._pending = None

    async def aclose(self) -> None:
        await self._drop()

    async def __aenter__(self) -> AsyncFollowing:
        await self.open()
        return self

    async def __aexit__(self, *_: object) -> None:
        await self.aclose()
