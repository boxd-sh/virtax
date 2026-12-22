"""What client.network takes and answers."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime
from typing import Any

from .._convert import decode
from .._ids import AddressBlock, NetworkId, RouteTarget, Vni

__all__ = [
    "Evpn",
    "EvpnChange",
    "EvpnSeen",
    "Extern",
    "ExternChange",
    "ExternSeen",
    "Network",
    "Routes",
    "Sessions",
]


@dataclass(frozen=True, slots=True, kw_only=True)
class Evpn:
    """What a caller says of a routed network of an EVPN fabric to connect a network to it. Whoever runs the fabric
    gives all three; virtax asks the fabric nothing, and nothing checks them against it: a number or a target that is
    wrong connects the network to nothing, or to another routed network, and what the network has learned (EvpnSeen) is
    where that shows."""

    vni: Vni | int
    import_: tuple[RouteTarget | str, ...] | list[RouteTarget | str]
    """The routes of the fabric this network takes in: every route that carries one of these targets. One at least."""
    export: tuple[RouteTarget | str, ...] | list[RouteTarget | str]
    """The targets this network's own routes carry, so that the fabric's routed network takes them in. One at least."""


Extern = Evpn
"""What a network is connected to outside the cluster, as a caller says it: one kind, evpn."""


@dataclass(frozen=True, slots=True, kw_only=True)
class EvpnChange:
    """The route targets a connected network imports or exports from now on: each list given replaces the one it had,
    and one not given stays as it is."""

    import_: tuple[RouteTarget | str, ...] | list[RouteTarget | str] | None = None
    export: tuple[RouteTarget | str, ...] | list[RouteTarget | str] | None = None


ExternChange = EvpnChange
"""A change of what a connected network is connected to: one kind, evpn."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Routes:
    learned: int
    """How many routes of the fabric the cluster takes in for this network, counted on the host that holds the most.
    Nothing while no host has a session up, and nothing for good when the targets are wrong."""
    announced: int
    """How many routes the cluster's hosts announce for this network, added up."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Sessions:
    """The sessions with the fabric over every host of the cluster that has an endpoint: how many are up, and how many
    the hosts' configurations name. With none up nothing is learned or announced."""

    up: int
    of: int


@dataclass(frozen=True, slots=True, kw_only=True)
class EvpnSeen:
    """A connected network as it is read back: what the caller said of the fabric, and what the cluster's hosts last
    said of it. None of the second is agreed by the cluster: it is what the control node that answers last heard."""

    vni: Vni
    import_: tuple[RouteTarget, ...]
    export: tuple[RouteTarget, ...]
    routes: Routes
    sessions: Sessions
    said: datetime | None
    """When a host last said any of this; not there until one has."""


ExternSeen = EvpnSeen
"""What a network is connected to outside the cluster, as it is read back: one kind, evpn."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Network:
    """Machines whose nets are on one network reach each other, and nothing on another network reaches them."""

    id: NetworkId
    range: AddressBlock | None
    """The addresses the nets on this network are given, when the network was made with a range of its own. A
    connected network always has one."""
    extern: ExternSeen | None
    """What the network is connected to outside the cluster; not there on a network of the cluster's own."""
    name: str | None
    """What a person calls the thing. Any number of things can have the same name: only the id tells them apart."""
    labels: dict[str, str]
    tags: tuple[str, ...]
    made: datetime


def read_network(message: Any) -> Network:
    """A network as the wire's virtax.machine.Network has it."""
    extern: ExternSeen | None = None
    if message.HasField("extern") and message.extern.WhichOneof("kind") == "evpn":
        extern = decode(EvpnSeen, message.extern.evpn)
    return decode(Network, message, extern=extern)
