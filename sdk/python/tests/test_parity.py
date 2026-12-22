"""The blocking client and the asyncio one have the same services, the same calls and the same signatures: neither can
lack what the other has."""

from __future__ import annotations

import inspect
import re

import virtax

ASYNC_NAMES = re.compile(r"\bAsync(?=[A-Z])")
SPELLED = {"AsyncIterator": "Iterator", "AsyncIterable": "Iterable"}


def _blocking(text: str) -> str:
    for one, other in SPELLED.items():
        text = text.replace(one, other)
    return ASYNC_NAMES.sub("", text)


def _calls(cls: type) -> dict[str, inspect.Signature]:
    return {
        name: inspect.signature(member)
        for name, member in vars(cls).items()
        if callable(member) and not name.startswith("_")
    }


def _shape(signature: inspect.Signature, blocking: bool) -> list[tuple[str, object, object, str]]:
    said: list[tuple[str, object, object, str]] = [
        (one.name, one.kind, one.default, str(one.annotation) if blocking else _blocking(str(one.annotation)))
        for one in signature.parameters.values()
    ]
    answer = str(signature.return_annotation)
    said.append(("return", None, None, answer if blocking else _blocking(answer)))
    return said


def _services(client: type) -> dict[str, str]:
    source = inspect.getsource(vars(client)["__init__"])
    return dict(re.findall(r"self\.(\w+) = (\w+)\(self\._wire\)", source))


def test_both_clients_have_the_same_services() -> None:
    asyncio_services = _services(virtax.AsyncClient)
    blocking_services = _services(virtax.Client)
    assert len(asyncio_services) == 22
    assert {name: _blocking(cls) for name, cls in asyncio_services.items()} == blocking_services


def test_every_call_is_in_both_with_the_same_signature() -> None:
    for name, cls in _services(virtax.AsyncClient).items():
        asyncio_class = getattr(virtax, cls)
        blocking_class = getattr(virtax, _blocking(cls))
        asyncio_calls = _calls(asyncio_class)
        blocking_calls = _calls(blocking_class)
        assert set(asyncio_calls) == set(blocking_calls), name
        for call, signature in asyncio_calls.items():
            assert _shape(signature, blocking=False) == _shape(blocking_calls[call], blocking=True), f"{name}.{call}"
            assert inspect.iscoroutinefunction(getattr(asyncio_class, call)) or call in ("ref",), f"{name}.{call}"
            assert not inspect.iscoroutinefunction(getattr(blocking_class, call)), f"{name}.{call}"


def test_streams_iterate_each_its_own_way() -> None:
    assert hasattr(virtax.AsyncStream, "__anext__") and hasattr(virtax.AsyncStream, "__aenter__")
    assert hasattr(virtax.Stream, "__next__") and hasattr(virtax.Stream, "__enter__")
    assert hasattr(virtax.AsyncDuplex, "__anext__") and hasattr(virtax.Duplex, "__next__")
