"""What every kind of thing shares: how a caller describes it and narrows a list by it, and a thing given as its id or
as the thing itself."""

from __future__ import annotations

from collections.abc import Iterator, Mapping, Sequence
from typing import Protocol

from . import _given
from ._proto.virtax.machine import model_pb2

GiB = 1 << 30
"""A gibibyte in bytes: 4 * virtax.GiB is four of them."""
MiB = 1 << 20
"""A mebibyte in bytes."""

PIECE = MiB
"""The most bytes a caller gave that go in one message: what the control API takes in one is larger, and a larger
piece is cut to this, however the caller cut its bytes."""


def pieces(given: bytes | bytearray | memoryview) -> Iterator[bytes]:
    """GIVEN in order, in pieces of at most PIECE bytes; nothing for nothing."""
    whole = memoryview(given)
    # By bytes, whatever the view's items are; a view not laid out in one run is copied into one first.
    whole = (whole if whole.c_contiguous else memoryview(bytes(whole))).cast("B")
    for at in range(0, len(whole), PIECE):
        yield whole[at : at + PIECE].tobytes()


class _HasId(Protocol):
    @property
    def id(self) -> str: ...


def ref(thing: _HasId | str, field: str) -> str:
    """The id of THING, given as its id or as the thing itself as the SDK gave it (the spec's context9)."""
    if isinstance(thing, str):
        return thing
    found = getattr(thing, "id", None)
    if not isinstance(found, str):
        raise TypeError(f"{field} must be an id or a thing the SDK gave, not {thing!r}")
    return found


def refs(things: Sequence[_HasId | str], field: str) -> list[str]:
    if isinstance(things, str):
        raise TypeError(f"{field} must be a list, not {things!r}")
    return [ref(one, f"{field}[{index}]") for index, one in enumerate(things)]


def labels_of(field: str, labels: Mapping[str, str]) -> dict[str, str]:
    if not isinstance(labels, Mapping):
        raise TypeError(f"{field} must be a mapping of str to str, not {labels!r}")
    for key, value in labels.items():
        _given.text(f"{field} key", key)
        _given.text(f"{field}[{key!r}]", value)
    return dict(labels)


def tags_of(field: str, tags: Sequence[str]) -> list[str]:
    if isinstance(tags, str) or not isinstance(tags, Sequence):
        raise TypeError(f"{field} must be a list of str, not {tags!r}")
    return [_given.text(f"{field}[{index}]", one) for index, one in enumerate(tags)]


def describe(
    described: model_pb2.Described,
    name: str | None,
    labels: Mapping[str, str] | None,
    tags: Sequence[str] | None,
) -> None:
    """What the caller says of a thing written into DESCRIBED; what it does not give is left out, and so left as it is
    by an update."""
    if name is not None:
        described.name = _given.text("name", name)
    if labels is not None:
        described.labels.SetInParent()
        described.labels.labels.update(labels_of("labels", labels))
    if tags is not None:
        described.tags.SetInParent()
        described.tags.tags.extend(tags_of("tags", tags))


def matching(
    message: model_pb2.Matching,
    name: str | None,
    labels: Mapping[str, str] | None,
    tags: Sequence[str] | None,
) -> None:
    """A list narrowed to the things of this very name, with every one of these labels and of these tags; what is not
    given narrows nothing."""
    if name is not None:
        message.name = _given.text("name", name)
    if labels is not None:
        message.labels.update(labels_of("labels", labels))
    if tags is not None:
        message.tags.extend(tags_of("tags", tags))
