"""What client.host takes and answers."""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime
from typing import ClassVar, Literal

from .._ids import AddressBlock, CertificateId, HostId, HostName, MachineId, OutsideAddress, ZoneId

__all__ = ["ByCluster", "ByOwner", "Host", "HostDns", "HostTarget", "Mode"]

Mode = Literal["http", "tls", "pass"]
"""http: the ingress node ends TLS with the host's certificate and passes each HTTP request on to the machine; tls: it
ends TLS and passes what is inside on as plain TCP; pass: it reads the name the caller asks for without ending TLS and
passes the whole connection on, and the machine ends TLS itself."""


@dataclass(frozen=True, slots=True, kw_only=True)
class HostTarget:
    """A port of a machine, on the address of its first net."""

    machine: MachineId | str
    port: int


@dataclass(frozen=True, slots=True, kw_only=True)
class ByCluster:
    """The name is in one of the cluster's zones, and the cluster keeps its records."""

    wire: ClassVar[str] = "cluster"
    zone: ZoneId


@dataclass(frozen=True, slots=True, kw_only=True)
class ByOwner:
    """The name is in no zone of the cluster: whoever owns it points it at these addresses, the addresses for hosts."""

    wire: ClassVar[str] = "owner"
    addresses: tuple[OutsideAddress, ...]


HostDns = ByCluster | ByOwner
"""Who keeps a host's name in DNS."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Host:
    """A name in DNS given to a port of a machine.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    id: HostId
    hostname: HostName
    """The name in DNS the outside reaches the host by; the host's own name, like any thing's, is only what a person
    calls it."""
    mode: Mode | str
    to: HostTarget | None
    """Where the host sends its connections; nothing when it was made or pointed so, and once the machine it pointed at
    has been removed, until it is pointed at a machine."""
    certificate: CertificateId | None
    """The certificate the ingress node shows for the name; every host has one except a pass host, which has none."""
    from_: tuple[AddressBlock, ...]
    """Who may connect, by address; everyone when none is given."""
    proxy_protocol: bool | None
    """Whether the ingress node starts each connection to the machine with the header of the PROXY protocol, version 2,
    which carries the caller's address. Off unless said: a machine that does not expect it cannot read the
    connection."""
    wakes: bool
    """Whether a connection that arrives for the host while its machine is hibernated wakes the machine. Off unless
    said."""
    dns: HostDns = field(metadata={"oneof": "dns"})
    resolves: bool
    """True once the name resolves, from the outside, to the addresses for hosts; at once for a name in a zone that is
    handed to the cluster."""
    ready: bool
    """True once the name resolves and, unless the host passes TLS through, its certificate is issued."""
    name: str | None
    """What a person calls the thing. Any number of things can have the same name: only the id tells them apart."""
    labels: dict[str, str]
    tags: tuple[str, ...]
    made: datetime
    """When the thing was made."""
