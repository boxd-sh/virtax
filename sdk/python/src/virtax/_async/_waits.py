"""The waits on a machine (the spec's conveniences wait, until and watch): what was asked waited for until the machine
is there, a phase waited for without asking anything, and the machine followed as it changes.

Every one follows the cluster's events about the machine from before it reads the machine or asks anything of it: what
is asked is asked only once the events have started, since control fixes where a stream of events begins when it
starts it, so that everything done from then on is in it, the call-off of what was asked included; asked before, what
it did before the stream started would be told to no one, and a read cannot tell a call-off from the one before it.
When the events have not started within ten seconds the wait fails, TimedOut, having asked for nothing. None has a time
limit of its own, and giving one up gives up only the wait, never what was asked.
"""

from __future__ import annotations

from collections.abc import AsyncIterator, Awaitable, Callable
from dataclasses import dataclass
from typing import Generic, TypeVar

from virtax._failures import Missing, NoSuchMachine, VirtaxError
from virtax._proto.virtax.cluster import cluster_pb2 as cluster_model
from virtax._proto.virtax.control import cluster_pb2, machine_pb2
from virtax._proto.virtax.machine import machine_pb2 as machine_model
from virtax._words import word

from ._wire import AsyncStream, AsyncWire, Method

EVENTS = Method("virtax.control.cluster.Cluster", "Events", cluster_pb2.EventsRequest, cluster_pb2.Event)
GET = Method("virtax.control.machine.Machine", "Get", machine_pb2.GetRequest, cluster_model.Placed)

STARTED_WITHIN = 10.0
"""How long a wait waits for its stream of events to have started before it gives up, having asked for nothing."""

M = TypeVar("M")
_PHASE = machine_model.Phase.DESCRIPTOR
_DOING = cluster_model.Doing.DESCRIPTOR


@dataclass(frozen=True)
class _Phase:
    phase: str


@dataclass(frozen=True)
class _Moved:
    """A move as its answer said it: from the worker the machine was on to the one it was going to, either None only
    when the answer did not say."""

    from_: str | None
    to: str | None


_Until = _Phase | _Moved


@dataclass
class _Seen:
    """What a move's wait has seen of the move so far.

    switched: its switch, a read with the machine on `to`, or the event that it moved there; a record merely arriving
    from elsewhere may be an earlier move's. current: a read at or past the move's agreement, one with the machine
    moving to `to`, or the switch, or a call-off's event since the events were followed; before that a read may still
    show the call-off of the move before it."""

    switched: bool = False
    current: bool = False

    def read(self, now: cluster_model.Placed, to: str) -> None:
        on = now.on if now.HasField("on") else None
        moving = now.moving if now.HasField("moving") else None
        switched = on == to
        self.switched |= switched
        self.current |= switched or moving == to


@dataclass(frozen=True)
class Ended:
    """How a wait ended, before the machine is turned into the SDK's: arrived, called off or overtaken."""

    how: str
    machine: cluster_model.Placed
    doing: str = ""
    why: str = ""


_ABOUT = "about"
_REMOVED = "removed"
_CALLED_OFF = "called-off"


class _Following:
    """The cluster's events about one machine, or about every machine until the one asked for is known (a machine being
    made has no id before it is made)."""

    def __init__(self, wire: AsyncWire, machine: str | None) -> None:
        self._wire = wire
        self.machine = machine
        self._last: int | None = None
        self._events: AsyncStream[cluster_pb2.Event] | None = None

    async def start(self) -> None:
        self._events = await self._open(None, STARTED_WITHIN)

    async def _open(self, after: int | None, within: float | None) -> AsyncStream[cluster_pb2.Event]:
        request = cluster_pb2.EventsRequest(follow=True)
        if self.machine is not None:
            request.machine = self.machine
        if after is not None:
            request.after = after
        return await self._wire.stream(EVENTS, request, lambda event: event, within=within)

    async def next(self) -> tuple[str, str]:
        """The next event about the machine: what kind it is, and for a move where the machine went. A stream that
        ended or broke is followed again after the last event seen, and counts as one: the machine is read again."""
        assert self._events is not None
        while True:
            try:
                event = await self._events.__anext__()
            except (StopAsyncIteration, VirtaxError):
                await self._events.aclose()
                self._events = await self._open(self._last, None)
                return (_ABOUT, "")
            self._last = event.at
            if self.machine is None:
                continue
            what = event.WhichOneof("what")
            if what == "machine_removed" and event.machine_removed.machine == self.machine:
                return (_REMOVED, "")
            if what == "changed" and event.changed.id == self.machine:
                return (_REMOVED, "") if event.changed.gone else (_ABOUT, "")
            if what == "machine_moved" and event.machine_moved.machine == self.machine:
                return ("moved", event.machine_moved.to)
            if what == "machine_called_off" and event.machine_called_off.machine == self.machine:
                return (_CALLED_OFF, "")
            if what in ("machine_created", "machine_phase") and getattr(event, what).machine == self.machine:
                return (_ABOUT, "")

    async def aclose(self) -> None:
        if self._events is not None:
            await self._events.aclose()


async def _read(wire: AsyncWire, machine: str) -> cluster_model.Placed:
    return await wire.unary(GET, machine_pb2.GetRequest(machine=machine))


def _landed(now: cluster_model.Placed, to: str) -> bool:
    """Whether a read shows the move to `to` landed, whatever is asked of the machine afterwards: on `to` and no
    longer arriving there, or arriving elsewhere from `to`, which it can only be once it had landed there."""
    on = now.on if now.HasField("on") else None
    arriving = now.arriving if now.HasField("arriving") else None
    return (on == to and arriving is None) or (arriving is not None and getattr(arriving, "from") == to)


def _moved(now: cluster_model.Placed, from_: str | None, to: str, seen: _Seen) -> Ended | None:
    """The one predicate of a waited move from `from_` to `to`, the same as vx's and the other SDKs'."""
    on = now.on if now.HasField("on") else None
    if _landed(now, to):
        return Ended("arrived", now)
    if now.HasField("called_off") and now.called_off.doing == cluster_model.DOING_MOVE and on != to and seen.current:
        return Ended("called-off", now, "move", now.called_off.why)
    if word(_PHASE, now.wanted) not in ("running", "paused"):
        return Ended("overtaken", now)
    if now.HasField("moving") or now.HasField("arriving"):
        return None
    if on is not None and on == from_:
        if seen.switched:
            return Ended("called-off", now, "move", f"the move was undone: the machine is on {on} again")
        return None
    if on is not None and on != to:
        return Ended("overtaken", now)
    return None


def _judged(now: cluster_model.Placed, until: _Until, asked: str | None, seen: _Seen) -> Ended | None:
    if isinstance(until, _Moved) and until.to is not None:
        return _moved(now, until.from_, until.to, seen)
    if now.HasField("called_off") and word(_DOING, now.called_off.doing) == asked:
        return Ended("called-off", now, word(_DOING, now.called_off.doing), now.called_off.why)
    wanted, phase = word(_PHASE, now.wanted), word(_PHASE, now.phase)
    if isinstance(until, _Phase):
        if wanted != until.phase:
            return Ended("overtaken", now)
        return Ended("arrived", now) if phase == until.phase else None
    if wanted not in ("running", "paused"):
        return Ended("overtaken", now)
    if not now.HasField("moving") and not now.HasField("arriving") and phase in ("running", "paused"):
        return Ended("arrived", now)
    return None


async def _settle(wire: AsyncWire, events: _Following, machine: str, until: _Until, asked: str | None) -> Ended:
    seen = _Seen()
    while True:
        now = await _read(wire, machine)
        if isinstance(until, _Moved) and until.to is not None:
            seen.read(now, until.to)
        ended = _judged(now, until, asked, seen)
        if ended is not None:
            return ended
        kind, where = await events.next()
        if kind == "moved" and isinstance(until, _Moved) and until.to is not None and where == until.to:
            seen.switched = True
            seen.current = True
        elif kind == _CALLED_OFF:
            seen.current = True


async def arrive(
    wire: AsyncWire,
    machine: str | None,
    phase: str,
    asked: str | None,
    ask: Callable[[], Awaitable[str]],
) -> Ended:
    """ASK made once the events about MACHINE (every machine's, for one not made yet) have started, then waited on
    until the machine is in PHASE, or what was asked is called off, or it is wanted otherwise."""
    events = _Following(wire, machine)
    await events.start()
    try:
        made = await ask()
        events.machine = made
        return await _settle(wire, events, made, _Phase(phase), asked)
    finally:
        await events.aclose()


async def move(wire: AsyncWire, machine: str, ask: Callable[[], Awaitable[tuple[str | None, str | None]]]) -> Ended:
    """A move asked once the events have started, waited on until the machine is on the worker the move's answer says
    it is going to and no longer arriving there."""
    events = _Following(wire, machine)
    await events.start()
    try:
        from_, to = await ask()
        return await _settle(wire, events, machine, _Moved(from_, to), "move")
    finally:
        await events.aclose()


async def until(wire: AsyncWire, machine: str, phase: str) -> cluster_model.Placed:
    """MACHINE waited for until it is in PHASE, without asking anything of it; a machine removed meanwhile is the
    failure machine.get gives."""
    events = _Following(wire, machine)
    await events.start()
    try:
        while True:
            now = await _read(wire, machine)
            if word(_PHASE, now.phase) == phase:
                return now
            kind, _ = await events.next()
            if kind == _REMOVED:
                await _read(wire, machine)
    finally:
        await events.aclose()


class AsyncWatch(Generic[M]):
    """A machine as it changes: the machine as it is now, then again each time something of it a caller can see has
    changed, until it is removed. Leaving a `with` block over it, or closing it, ends it."""

    def __init__(self, wire: AsyncWire, machine: str, convert: Callable[[cluster_model.Placed], M]) -> None:
        self._wire = wire
        self._machine = machine
        self._convert = convert
        self._events: _Following | None = None
        self._given: M | None = None
        self._ended = False

    async def _start(self) -> AsyncWatch[M]:
        self._events = _Following(self._wire, self._machine)
        await self._events.start()
        return self

    def __aiter__(self) -> AsyncIterator[M]:
        return self

    async def __anext__(self) -> M:
        assert self._events is not None
        while not self._ended:
            if self._given is not None:
                kind, _ = await self._events.next()
                if kind == _REMOVED:
                    break
            try:
                now = self._convert(await _read(self._wire, self._machine))
            except Missing as missing:
                if isinstance(missing.failure, NoSuchMachine):
                    break
                raise
            if now != self._given:
                self._given = now
                return now
        await self.aclose()
        raise StopAsyncIteration

    async def aclose(self) -> None:
        self._ended = True
        if self._events is not None:
            await self._events.aclose()

    async def __aenter__(self) -> AsyncWatch[M]:
        return self

    async def __aexit__(self, *_: object) -> None:
        await self.aclose()


async def watch(wire: AsyncWire, machine: str, convert: Callable[[cluster_model.Placed], M]) -> AsyncWatch[M]:
    """MACHINE followed as it changes, given once its events have started."""
    return await AsyncWatch(wire, machine, convert)._start()
