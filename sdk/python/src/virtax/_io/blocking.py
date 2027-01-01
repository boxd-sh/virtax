"""The blocking transport: what virtax._io.aio does for asyncio, under the same names, for a client that blocks."""

from __future__ import annotations

import queue
import socket
import threading
import time
from collections.abc import Callable, Iterator
from typing import Generic, TypeVar, cast

import grpc

from .aio import OPTIONS, PINGED, _addresses, _certificate
from .aio import Unanswered as Unanswered

Request = TypeVar("Request")
Answer = TypeVar("Answer")

RpcError = grpc.RpcError
Metadata = tuple[tuple[str, str | bytes], ...]


class Channel:
    """One connection to one place: a control node, or the API as the outside reaches it."""

    def __init__(self, target: str, credentials: grpc.ChannelCredentials | None, *, pinged: bool) -> None:
        self.target = target
        options = PINGED if pinged else OPTIONS
        if credentials is None:
            self._channel = grpc.insecure_channel(target, options=options)
        else:
            self._channel = grpc.secure_channel(target, credentials, options=options)

    def ready(self, within: float) -> bool:
        future = grpc.channel_ready_future(self._channel)
        try:
            future.result(timeout=within)
        except grpc.FutureTimeoutError:
            return False
        finally:
            future.cancel()
        return True

    def unary(
        self,
        path: str,
        request: Request,
        serialize: Callable[[Request], bytes],
        deserialize: Callable[[bytes], Answer],
        metadata: Metadata,
        within: float | None = None,
    ) -> Answer:
        call = self._channel.unary_unary(path, request_serializer=serialize, response_deserializer=deserialize)
        if within is None:
            return call(request, metadata=metadata)
        answering = call.future(request, metadata=metadata)
        try:
            return answering.result(timeout=within)
        except grpc.FutureTimeoutError:
            answering.cancel()
            raise Unanswered from None

    def upload(
        self,
        path: str,
        requests: Iterator[Request],
        serialize: Callable[[Request], bytes],
        deserialize: Callable[[bytes], Answer],
        metadata: Metadata,
        within: float | None = None,
    ) -> Answer:
        call = self._channel.stream_unary(path, request_serializer=serialize, response_deserializer=deserialize)
        if within is None:
            return call(requests, metadata=metadata)
        since = _Since()
        answering = call.future(since.counted(requests), metadata=metadata)
        while True:
            try:
                return answering.result(timeout=since.left(within))
            except grpc.FutureTimeoutError:
                if since.over(within):
                    answering.cancel()
                    raise Unanswered from None

    def stream(
        self,
        path: str,
        request: Request,
        serialize: Callable[[Request], bytes],
        deserialize: Callable[[bytes], Answer],
        metadata: Metadata,
    ) -> Streaming[Answer]:
        call = self._channel.unary_stream(path, request_serializer=serialize, response_deserializer=deserialize)
        return Streaming(call(request, metadata=metadata))

    def duplex(
        self,
        path: str,
        serialize: Callable[[Request], bytes],
        deserialize: Callable[[bytes], Answer],
        metadata: Metadata,
    ) -> Duplex[Request, Answer]:
        call = self._channel.stream_stream(path, request_serializer=serialize, response_deserializer=deserialize)
        return Duplex(lambda requests: call(requests, metadata=metadata))

    def abandon(self) -> None:
        self.close()

    def close(self) -> None:
        # gRPC polls a channel's state on a thread of its own for up to 0.2 s after the last wait for it to be ready,
        # and a channel closed under it says so on that thread: the close waits for it to have stopped, a moment.
        state = getattr(self._channel, "_connectivity_state", None)
        for _ in range(10):
            if state is None or not getattr(state, "polling", False):
                break
            time.sleep(0.05)
        self._channel.close()


class _Since:
    """When an upload's last request was handed on, or its requests ended: None while the caller's next is awaited."""

    def __init__(self) -> None:
        self.at: float | None = None

    def left(self, within: float) -> float:
        if self.at is None:
            return within
        return max(self.at + within - time.monotonic(), 0.0)

    def over(self, within: float) -> bool:
        return self.at is not None and time.monotonic() - self.at >= within

    def counted(self, requests: Iterator[Request]) -> Iterator[Request]:
        for request in requests:
            self.at = time.monotonic()
            yield request
            self.at = None
        self.at = time.monotonic()


class _Watchdog:
    """One stream's watch for its bound: a thread of its own, armed as the caller waits for an item and settled when
    it comes, that cancels the call once an item is late. It leaves once a minute has passed with nothing armed, and
    is started again by the next arm."""

    IDLE = 60.0

    def __init__(self, call: grpc.Call) -> None:
        self._call = call
        self._lock = threading.Condition()
        self._due: float | None = None
        self._fired = False
        self._ended = False
        self._thread: threading.Thread | None = None

    def arm(self, within: float) -> None:
        with self._lock:
            self._due = time.monotonic() + within
            if self._thread is None:
                self._thread = threading.Thread(target=self._watch, daemon=True)
                self._thread.start()
            self._lock.notify()

    def settle(self) -> bool:
        """Disarmed; whether the item was late and the call cancelled."""
        with self._lock:
            self._due = None
            self._lock.notify()
            return self._fired

    def fired(self) -> bool:
        with self._lock:
            return self._fired

    def end(self) -> None:
        with self._lock:
            self._ended = True
            self._lock.notify()

    def _watch(self) -> None:
        with self._lock:
            while not self._ended:
                if self._due is None:
                    if not self._lock.wait(self.IDLE) and self._due is None:
                        self._thread = None
                        return
                    continue
                left = self._due - time.monotonic()
                if left > 0:
                    self._lock.wait(left)
                    continue
                self._fired = True
                self._due = None
                self._thread = None
                break
            else:
                self._thread = None
                return
        self._call.cancel()


class Streaming(Generic[Answer]):
    """A call that answers a stream: started once the API has answered it, read item by item until it ends."""

    def __init__(self, call: object) -> None:
        self._call = call
        self._watchdog: _Watchdog | None = None

    def started(self, within: float | None) -> bool:
        return _started(self._call, within)

    def next(self, within: float | None = None) -> Answer | None:
        if within is None:
            try:
                return next(cast(Iterator[Answer], self._call))
            except StopIteration:
                return None
        if self._watchdog is None:
            self._watchdog = _Watchdog(cast(grpc.Call, self._call))
        if self._watchdog.fired():
            raise Unanswered
        self._watchdog.arm(within)
        try:
            item = next(cast(Iterator[Answer], self._call))
        except StopIteration:
            item = None
        except grpc.RpcError:
            if self._watchdog.settle():
                raise Unanswered from None
            raise
        if self._watchdog.settle():
            raise Unanswered
        if item is None:
            self._watchdog.end()
        return item

    def cancel(self) -> None:
        if self._watchdog is not None:
            self._watchdog.end()
        cast(grpc.Call, self._call).cancel()


_END = object()


class Duplex(Generic[Request, Answer]):
    """A call that is sent a stream and answers one: what is sent goes through a queue the call reads from."""

    def __init__(self, start: Callable[[Iterator[Request]], object]) -> None:
        self._sent: queue.Queue[object] = queue.Queue()
        self._call = start(cast(Iterator[Request], iter(self._sent.get, _END)))

    def started(self, within: float | None) -> bool:
        return _started(self._call, within)

    def send(self, request: Request) -> None:
        self._sent.put(request)

    def end(self) -> None:
        self._sent.put(_END)

    def next(self) -> Answer | None:
        try:
            return next(cast(Iterator[Answer], self._call))
        except StopIteration:
            return None

    def cancel(self) -> None:
        self._sent.put(_END)
        cast(grpc.Call, self._call).cancel()


def _started(call: object, within: float | None) -> bool:
    answered = cast(grpc.Call, call)
    if within is None:
        answered.initial_metadata()
    else:
        waiting = threading.Thread(target=answered.initial_metadata, daemon=True)
        waiting.start()
        waiting.join(within)
        if waiting.is_alive():
            return False
    future = cast("grpc.Future[object]", call)
    if future.done() and answered.code() != grpc.StatusCode.OK:
        raise cast(grpc.RpcError, call)
    return True


TIMED_OUT = object()

Item = TypeVar("Item")


_OVER = object()
"""Put back in a Pending's queue by whoever took the stream's end or failure, for any other reader waiting on it."""


class Pending(Generic[Item]):
    """The next item of a stream, waited for at most a while: a thread of its own reads the stream, and an item that
    has not come yet is there for the next wait. Once the stream has given its end or its failure, every read after
    it ends at once, as the asyncio client's does: the end reaches each reader, and none is left waiting on a queue
    that nothing fills any more."""

    def __init__(self, items: Iterator[Item]) -> None:
        self._items = items
        self._read: queue.Queue[tuple[bool, Item | None] | BaseException | object] = queue.Queue()
        self._reader: threading.Thread | None = None
        self._over = False

    def _reading(self) -> None:
        try:
            for item in self._items:
                self._read.put((True, item))
            self._read.put((False, None))
        except BaseException as failed:
            self._read.put(failed)

    def next(self, within: float | None) -> Item | object:
        if self._over:
            raise StopIteration
        if self._reader is None:
            self._reader = threading.Thread(target=self._reading, daemon=True)
            self._reader.start()
        try:
            got = self._read.get(timeout=within)
        except queue.Empty:
            return TIMED_OUT
        if got is _OVER:
            self._read.put(_OVER)
            raise StopIteration
        if isinstance(got, BaseException):
            self._over = True
            self._read.put(_OVER)
            raise got
        more, item = cast(tuple[bool, Item | None], got)
        if not more:
            self._over = True
            self._read.put(_OVER)
            raise StopIteration
        return item

    def cancel(self) -> None:
        return None


T = TypeVar("T")


def spawn(work: T) -> T:
    """The blocking client's work is done as it is called: a send puts what it sends in the call's queue, and never
    waits on what the other end reads."""
    return work


def finished(task: T) -> T:
    """What the work did, done already: see spawn."""
    return task


def stop(task: object) -> None:
    """Nothing is left to call off: see spawn."""


def loop() -> object:
    """None: a blocking client's channels serve every call, from any thread."""
    return None


def lock() -> threading.Lock:
    return threading.Lock()


def sleep(seconds: float) -> None:
    time.sleep(seconds)


def monotonic() -> float:
    return time.monotonic()


def resolve(name: str) -> list[str]:
    try:
        found = socket.getaddrinfo(name, None, type=socket.SOCK_STREAM)
    except OSError:
        return []
    return _addresses(list(found))


def certificate(host: str, port: int, roots: bytes | None) -> str | None:
    return _certificate(host, port, roots)
