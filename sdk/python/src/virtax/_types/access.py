"""What client.access takes and answers."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime
from typing import Any, Literal

from .._convert import decode
from .._ids import AttemptId, KeyId, PairingId, PersonId

__all__ = [
    "ApiKey",
    "BeginAnswer",
    "CreateKeyAnswer",
    "MeAnswer",
    "PairAnswer",
    "PairingAnswer",
    "Person",
    "Session",
]


@dataclass(frozen=True, slots=True, kw_only=True)
class Person:
    """Someone the provider vouches for, as the provider describes them."""

    id: PersonId
    email: str
    name: str | None


@dataclass(frozen=True, slots=True, kw_only=True)
class Session:
    token: str
    """Proves on each call that the caller is the person signed in."""
    person: Person
    until: datetime
    """When the session ends by itself: the configuration says how long one lasts, 30 days when it does not."""


@dataclass(frozen=True, slots=True, kw_only=True)
class ApiKey:
    """An API key of a person."""

    id: KeyId
    of: PersonId
    """The person who made it: the key may do what that person may."""
    made: datetime
    expires: datetime | None
    """When the key stops working by itself; never, when not given."""
    used: datetime | None
    """When a call last carried it."""
    name: str | None
    """What a person calls the thing. Any number of things can have the same name: only the id tells them apart."""
    labels: dict[str, str]
    tags: tuple[str, ...]


@dataclass(frozen=True, slots=True, kw_only=True)
class BeginAnswer:
    attempt: AttemptId
    at: str
    """Where the browser goes to sign in with the provider."""


@dataclass(frozen=True, slots=True, kw_only=True)
class PairAnswer:
    pairing: PairingId
    code: str
    """Short enough to read and compare."""
    at: str
    """The address in the console where a person approves it."""


@dataclass(frozen=True, slots=True, kw_only=True)
class PairingAnswer:
    what: str | None
    """What is asking, such as vx on the computer build-7, as it said."""
    since: datetime


@dataclass(frozen=True, slots=True, kw_only=True)
class MeAnswer:
    """A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent
    as, in text ("7"); the wire's first value, where the wire names it so, as "unspecified"."""

    person: Person
    with_: Literal["session"] | KeyId | str
    """What proved it: a session, or the API key of this id."""


def read_me(message: Any) -> MeAnswer:
    which = message.WhichOneof("with")
    proved: Literal["session"] | KeyId = KeyId(message.key) if which == "key" else "session"
    return MeAnswer(person=decode(Person, message.person), with_=proved)


@dataclass(frozen=True, slots=True, kw_only=True)
class CreateKeyAnswer:
    key: ApiKey
    secret: str
    """Proves on each call that the caller holds the key. It is shown once, when the key is made, and never again."""
