"""A secret, named where a machine or a disk takes one; and what client.secret takes and answers."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime

from .._ids import StoreId

__all__ = ["Secret", "SecretRef", "SecretStore"]


@dataclass(frozen=True, slots=True, kw_only=True)
class SecretRef:
    """How anything else names a secret: its store and its name there."""

    store: StoreId | str
    name: str


@dataclass(frozen=True, slots=True, kw_only=True)
class SecretStore:
    """Secrets kept together; they can be set one by one, or all at once."""

    id: StoreId
    secrets: tuple[str, ...]
    """The names of the secrets in it; their values are never given back."""
    name: str | None
    """What a person calls the thing. Any number of things can have the same name: only the id tells them apart."""
    labels: dict[str, str]
    tags: tuple[str, ...]
    made: datetime


@dataclass(frozen=True, slots=True, kw_only=True)
class Secret:
    """What the cluster says of one secret; never its value."""

    store: StoreId
    name: str
    set: datetime | None
    """When its value was last set; not said for a secret set before the cluster began to keep this."""
    used_by: tuple[str, ...]
    """The ids of what refers to it right now: machines, certificates, issuers, registry credentials."""
