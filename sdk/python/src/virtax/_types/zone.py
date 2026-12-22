"""What client.zone takes and answers."""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime, timedelta
from typing import Literal

from .._ids import ZoneId

__all__ = ["DnsRecord", "RecordBy", "RecordKind", "Zone"]

RecordKind = Literal["a", "aaaa", "cname", "txt", "mx", "caa"]

RecordBy = Literal["cluster", "caller"]
"""cluster: made by the cluster, for a host or for a certificate's proof, and only the cluster changes it; caller: made
through the control API."""


@dataclass(frozen=True, slots=True, kw_only=True)
class DnsRecord:
    """One record of a zone."""

    name: str
    kind: RecordKind
    values: tuple[str, ...]
    ttl: timedelta = field(metadata={"unit": "seconds"})
    by: RecordBy


@dataclass(frozen=True, slots=True, kw_only=True)
class Zone:
    """A name for which the cluster answers DNS: for that name and every name under it."""

    id: ZoneId
    domain: str
    """The name in DNS the cluster answers for, with every name under it."""
    name_servers: tuple[str, ...]
    """The names of the ingress nodes' DNS listeners: what the zone above must name, in name server records, to hand
    this zone to the cluster."""
    delegated: bool
    """True once the zone above hands the zone to these name servers."""
    records: tuple[DnsRecord, ...]
    name: str | None
    """What a person calls the thing. Any number of things can have the same name: only the id tells them apart."""
    labels: dict[str, str]
    tags: tuple[str, ...]
    made: datetime
    """When the thing was made."""
