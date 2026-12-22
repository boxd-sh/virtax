"""What client.registry_credential takes and answers."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime

from .._ids import CredentialId
from .secret import SecretRef

__all__ = ["RegistryCredential"]


@dataclass(frozen=True, slots=True, kw_only=True)
class RegistryCredential:
    """A sign-in for one registry, made once and then named by whatever makes a disk from a private image of that
    registry."""

    id: CredentialId
    registry: str
    """A registry, written as the names of its images begin: its host and, when it has one, its port, such as ghcr.io
    or registry.example.com:5000, in lower case. Docker Hub is docker.io."""
    username: str
    secret: SecretRef | None
    """The secret its password is read from, when the password was given as a secret. A password that was given as
    words is kept with the credential. Either way the password is never given back."""
    name: str | None
    """What a person calls the thing. Any number of things can have the same name: only the id tells them apart."""
    labels: dict[str, str]
    tags: tuple[str, ...]
    made: datetime
