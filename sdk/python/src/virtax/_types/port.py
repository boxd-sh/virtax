"""What client.port takes and answers."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime
from typing import Literal

from .._ids import AddressBlock, MachineId, NetName, OutsideAddress, PortId

__all__ = ["PortRange", "Protocol", "PublicPort", "Target"]

Protocol = Literal["tcp", "udp"]


@dataclass(frozen=True, slots=True, kw_only=True)
class PortRange:
    """Every port from the first to the last, both included."""

    from_: int
    to: int


@dataclass(frozen=True, slots=True, kw_only=True)
class Target:
    """A port of one of a machine's nets."""

    machine: MachineId | str
    net: NetName | str
    port: int


@dataclass(frozen=True, slots=True, kw_only=True)
class PublicPort:
    """One port of one outside address, for one protocol, given out to a caller. A TCP port and a UDP port of the same
    number are two ports.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    id: PortId
    range: str
    address: OutsideAddress
    port: int
    protocol: Protocol | str
    to: Target | None
    """Where what arrives at the port goes; with none it is dropped."""
    from_: tuple[AddressBlock, ...]
    """Who may reach the port, by address; everyone when none is given."""
    name: str | None
    """What a person calls the thing. Any number of things can have the same name: only the id tells them apart."""
    labels: dict[str, str]
    tags: tuple[str, ...]
    made: datetime
    """When the thing was made."""
