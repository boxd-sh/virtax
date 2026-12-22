"""What client.range takes and answers."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal

from .._ids import AddressBlock, NodeName, OutsideAddress
from .port import PortRange

__all__ = ["Held", "Range", "RangeUse"]

RangeUse = Literal["ports", "hosts"]
"""ports: its addresses are given out port by port, as public ports; hosts: its addresses carry every host, on ports 80
and 443, and none of their ports is given out."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Held:
    """Which ingress node holds one of a range's addresses."""

    address: OutsideAddress
    by: NodeName


@dataclass(frozen=True, slots=True, kw_only=True)
class Range:
    """A range of outside addresses as the cluster knows it, as the common configuration has it.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    name: str
    use: RangeUse | str
    blocks: tuple[AddressBlock, ...]
    only: tuple[PortRange, ...]
    """In a range for ports: the spans of ports that are given out on its addresses, and no others; every port when
    none is given."""
    held: tuple[Held, ...]
    """Which ingress node holds each of the range's addresses, as the nodes' configurations say; an address no node
    holds is missing."""
