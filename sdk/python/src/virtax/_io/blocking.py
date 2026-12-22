"""The blocking transport: what virtax._io.aio does for asyncio, under the same names, for a client that blocks."""

from __future__ import annotations

import queue
import socket
import threading
import time
from collections.abc import Callable, Iterator
from typing import Generic, TypeVar, cast

import grpc

from .aio import OPTIONS, _addresses, _certificate

Request = TypeVar("Request")
Answer = TypeVar("Answer")

RpcError = grpc.RpcError
Metadata = tuple[tuple[str, str | bytes], ...]


class Channel:
    """One connection to one place: a control node, or the API as the outside reaches it."""

    def __init__(self, target: str, credentials: grpc.ChannelCredentials | None) -> None:
        self.target = target
        if credentials is None:
            self._channel = grpc.insecure_channel(target, options=OPTIONS)
        else:
            self._channel = grpc.secure_channel(target, credentials, options=OPTIONS)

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
    ) -> Answer:
        call = self._channel.unary_unary(path, request_serializer=serialize, response_deserializer=deserialize)
        return call(request, metadata=metadata)

    def upload(
        self,
        path: str,
        requests: Iterator[Request],
        serialize: Callable[[Request], bytes],
        deserialize: Callable[[bytes], Answer],
        metadata: Metadata,
    ) -> Answer:
        call = self._channel.stream_unary(path, request_serializer=serialize, response_deserializer=deserialize)
        return call(requests, metadata=metadata)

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

    def close(self) -> None:
        # gRPC polls a channel's state on a thread of its own for up to 0.2 s after the last wait for it to be ready,
        # and a channel closed under it says so on that thread: the close waits for it to have stopped, a moment.
        state = getattr(self._channel, "_connectivity_state", None)
        for _ in range(10):
            if state is None or not getattr(state, "polling", False):
                break
            time.sleep(0.05)
        self._channel.close()


class Streaming(Generic[Answer]):
    """A call that answers a stream: started once the API has answered it, read item by item until it ends."""

    def __init__(self, call: object) -> None:
        self._call = call

    def started(self, within: float | None) -> bool:
        return _started(self._call, within)

    def next(self) -> Answer | None:
        try:
            return next(cast(Iterator[Answer], self._call))
        except StopIteration:
            return None

    def cancel(self) -> None:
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
