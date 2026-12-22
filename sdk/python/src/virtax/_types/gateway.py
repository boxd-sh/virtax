"""What client.gateway takes and answers."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime

from .._ids import AddressBlock, GatewayId, MachineId, NodeName, OutsideAddress, SshKeyId

__all__ = ["Gateway", "GatewayKey", "HostKey", "SshKey"]


@dataclass(frozen=True, slots=True, kw_only=True)
class GatewayKey:
    """A key a gateway is made with, which may sign in at it."""

    key: str
    """A public key in OpenSSH's one-line form, such as ssh-ed25519 AAAA… with or without a comment."""
    users: tuple[str, ...] | None = None
    """The users inside the machine this key may sign in as; any user, unless given."""
    name: str | None = None


@dataclass(frozen=True, slots=True, kw_only=True)
class SshKey:
    """A key that may sign in at a gateway."""

    id: SshKeyId
    key: str
    """A public key in OpenSSH's one-line form."""
    fingerprint: str
    """The key's SHA-256 fingerprint, as SSH clients show it: SHA256:…"""
    users: tuple[str, ...]
    """The users inside the machine this key may sign in as; any user when none is given."""
    name: str | None
    """What a person calls the thing. Any number of things can have the same name: only the id tells them apart."""
    labels: dict[str, str]
    tags: tuple[str, ...]
    made: datetime
    """When the thing was made."""


@dataclass(frozen=True, slots=True, kw_only=True)
class HostKey:
    """A gateway's own key, which a client checks to know it has reached the right one; its private half is never
    shown."""

    key: str
    fingerprint: str


@dataclass(frozen=True, slots=True, kw_only=True)
class Gateway:
    """One TCP port of an outside address on which an ingress node speaks SSH for one machine."""

    id: GatewayId
    range: str
    address: OutsideAddress
    port: int
    held: NodeName
    """The ingress node that holds the address, and so answers for the gateway."""
    to: MachineId | None
    """The oci machine a client lands in; with none, every sign-in is refused."""
    from_: tuple[AddressBlock, ...]
    """Who may connect, by address; everyone when none is given."""
    host_key: HostKey
    keys: tuple[SshKey, ...]
    """The keys that may sign in; with none, nobody can."""
    name: str | None
    """What a person calls the thing. Any number of things can have the same name: only the id tells them apart."""
    labels: dict[str, str]
    tags: tuple[str, ...]
    made: datetime
    """When the thing was made."""
