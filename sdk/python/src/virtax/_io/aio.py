"""The transport for asyncio: what the blocking client does another way, and nothing else.

The client itself is written once, for asyncio (virtax._async), and the blocking one is made from it by taking the
awaits out; these few things cannot be made so, and virtax._io.blocking has each of them under the same name.
"""

from __future__ import annotations

import asyncio
import socket
import ssl
import time
from collections.abc import AsyncIterator, Callable, Sequence
from typing import Any, Generic, TypeVar

import grpc
import grpc.aio

Request = TypeVar("Request")
Answer = TypeVar("Answer")

RpcError = grpc.aio.AioRpcError
Metadata = tuple[tuple[str, str | bytes], ...]

OPTIONS = [("grpc.max_receive_message_length", 64 << 20), ("grpc.http2.lookahead_bytes", 32 << 20)]


class Channel:
    """One connection to one place: a control node, or the API as the outside reaches it."""

    def __init__(self, target: str, credentials: grpc.ChannelCredentials | None) -> None:
        self.target = target
        if credentials is None:
            self._channel = grpc.aio.insecure_channel(target, options=OPTIONS)
        else:
            self._channel = grpc.aio.secure_channel(target, credentials, options=OPTIONS)

    async def ready(self, within: float) -> bool:
        """Whether the channel can carry a call, waiting for it at most WITHIN seconds."""
        try:
            await asyncio.wait_for(self._channel.channel_ready(), within)
        except (asyncio.TimeoutError, grpc.aio.AioRpcError):
            return False
        return True

    async def unary(
        self,
        path: str,
        request: Request,
        serialize: Callable[[Request], bytes],
        deserialize: Callable[[bytes], Answer],
        metadata: Metadata,
    ) -> Answer:
        call = self._channel.unary_unary(path, request_serializer=serialize, response_deserializer=deserialize)
        return await call(request, metadata=metadata)

    async def upload(
        self,
        path: str,
        requests: AsyncIterator[Request],
        serialize: Callable[[Request], bytes],
        deserialize: Callable[[bytes], Answer],
        metadata: Metadata,
    ) -> Answer:
        call = self._channel.stream_unary(path, request_serializer=serialize, response_deserializer=deserialize)
        return await call(requests, metadata=metadata)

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
        return Duplex(call(metadata=metadata))

    async def close(self) -> None:
        await self._channel.close()


class Streaming(Generic[Answer]):
    """A call that answers a stream: started once the API has answered it, read item by item until it ends."""

    def __init__(self, call: grpc.aio.UnaryStreamCall[Any, Answer]) -> None:
        self._call = call

    async def started(self, within: float | None) -> bool:
        """Waits until the API has answered the call, at most WITHIN seconds when given: False when it has not."""
        return await _started(self._call, within)

    async def next(self) -> Answer | None:
        """The next item, or None once the stream has ended; a failure the stream ends with is raised."""
        item = await self._call.read()
        if item is grpc.aio.EOF:
            return None
        return item  # type: ignore[return-value]

    def cancel(self) -> None:
        self._call.cancel()


class Duplex(Generic[Request, Answer]):
    """A call that is sent a stream and answers one."""

    def __init__(self, call: grpc.aio.StreamStreamCall[Request, Answer]) -> None:
        self._call = call

    async def started(self, within: float | None) -> bool:
        return await _started(self._call, within)

    async def send(self, request: Request) -> None:
        await self._call.write(request)

    async def end(self) -> None:
        await self._call.done_writing()

    async def next(self) -> Answer | None:
        item = await self._call.read()
        if item is grpc.aio.EOF:
            return None
        return item  # type: ignore[return-value]

    def cancel(self) -> None:
        self._call.cancel()


async def _started(call: grpc.aio.Call, within: float | None) -> bool:
    try:
        await asyncio.wait_for(call.initial_metadata(), within)
    except asyncio.TimeoutError:
        return False
    if call.done():
        code = await call.code()
        if code != grpc.StatusCode.OK:
            raise grpc.aio.AioRpcError(
                code, await call.initial_metadata(), await call.trailing_metadata(), await call.details()
            )
    return True


def lock() -> asyncio.Lock:
    """What one call holds while it opens the client, so that two at once open it once."""
    return asyncio.Lock()


async def sleep(seconds: float) -> None:
    await asyncio.sleep(seconds)


def monotonic() -> float:
    return time.monotonic()


async def resolve(name: str) -> list[str]:
    """Every address of NAME in DNS, IPv4 and IPv6, in the order the resolver gives them; none when it has none."""
    try:
        found = await asyncio.get_running_loop().getaddrinfo(name, None, type=socket.SOCK_STREAM)
    except OSError:
        return []
    return _addresses(found)


def _addresses(found: Sequence[tuple[object, object, object, object, tuple[object, ...]]]) -> list[str]:
    seen: list[str] = []
    for *_, address in found:
        host = str(address[0])
        if host not in seen:
            seen.append(host)
    return seen


async def certificate(host: str, port: int, roots: bytes | None) -> str | None:
    """Why the API at HOST refuses TLS here: "untrusted" or "misnamed", or None when it does not or cannot be told."""
    return await asyncio.get_running_loop().run_in_executor(None, _certificate, host, port, roots)


def _certificate(host: str, port: int, roots: bytes | None) -> str | None:
    context = ssl.create_default_context(cadata=roots.decode() if roots is not None else None)
    try:
        with (
            socket.create_connection((host, port), timeout=2) as raw,
            context.wrap_socket(raw, server_hostname=host),
        ):
            return None
    except ssl.SSLCertVerificationError as refused:
        return "misnamed" if refused.verify_code == 62 else "untrusted"
    except OSError:
        return None
