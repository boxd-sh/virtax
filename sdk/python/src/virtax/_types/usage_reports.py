"""What client.usage_reports answers."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime
from typing import Any, Literal

from .._convert import decode
from .._ids import ClusterId, LicenseId
from .license import Feature

__all__ = [
    "Because",
    "NodeSize",
    "ReportLicense",
    "ReportLicenseHeld",
    "ReportLicenseNone",
    "Reporting",
    "UsageReport",
]

Because = Literal["not-turned-off", "no-opt-out", "turned-off", "no-cluster-id"]
"""Why the cluster sends its reports, or does not."""


@dataclass(frozen=True, slots=True, kw_only=True)
class NodeSize:
    """One node of the cluster: which kind it is, and how many processors and how much memory its host has, as far as
    the node has said. Never its name or its address.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    kind: Literal["control", "worker", "ingress"] | str
    cpus: int | None
    memory: int | None


@dataclass(frozen=True, slots=True, kw_only=True)
class ReportLicenseNone:
    """No license is installed, or one is and its text is not taken.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    state: Literal["none", "rejected"] | str


@dataclass(frozen=True, slots=True, kw_only=True)
class ReportLicenseHeld:
    """A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent
    as, in text ("7"); the wire's first value, where the wire names it so, as "unspecified"."""

    state: Literal["valid", "expiring-soon", "grace", "expired"] | str
    id: LicenseId
    licensee: str
    """The one name a report ever holds, which boxd wrote into the license itself."""
    features: tuple[Feature | str, ...]


ReportLicense = ReportLicenseNone | ReportLicenseHeld
"""How the cluster stands with its license, as the control node that sends the report tells it."""


@dataclass(frozen=True, slots=True, kw_only=True)
class UsageReport:
    """One report: exactly these fields and nothing else. Nothing in it is a name, a label, a tag, an address, an
    image, a command, a variable of an environment, or anything else a person typed or a machine wrote."""

    format: int
    """Which form of report this is: 1. A field is added, taken away or given another meaning only under a new
    number."""
    cluster: ClusterId
    release: str
    """The release the control node that sends the report came from."""
    commit: str
    """The commit that control node was built from."""
    sent: datetime
    license: ReportLicense
    nodes: tuple[NodeSize, ...]
    """Every control node, every worker and every ingress node, by kind, then by processors, then by memory."""
    controls: int
    """How many control nodes the configuration names."""
    workers: int
    """How many workers are members."""
    ingress: int
    """How many ingress nodes are members."""
    worker_cpus: int
    """The processors of all workers together, as far as they have said."""
    worker_memory: int
    """The memory of all workers together, as far as they have said."""
    machines: int
    """How many machines there are, in any phase."""
    machine_cpus: int
    """The processors given to all machines together."""
    machine_memory: int
    """The memory given to all machines together: what they were given, never what they use."""
    disks: int
    networks: int
    points: int
    """How many points callers have; a hibernated machine's own point is not one."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Reporting:
    """A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent
    as, in text ("7"); the wire's first value, where the wire names it so, as "unspecified"."""

    sent: bool
    """Whether the cluster sends its reports now."""
    because: Because | str
    last: datetime | None
    """When the control node that leads last sent a report that the receiver took; not there when it has sent none
    since it began to lead."""
    next: UsageReport | None
    """The report exactly as it would be sent this instant, whether the configuration and the license have reports
    sent or not; not there only while the cluster has no id yet."""


_HELD: dict[str, Literal["valid", "expiring-soon", "grace", "expired"]] = {
    "valid": "valid",
    "expiring_soon": "expiring-soon",
    "grace": "grace",
    "expired": "expired",
}


def _license(message: Any) -> ReportLicense:
    which = message.WhichOneof("state")
    if which in _HELD:
        held = getattr(message, which)
        return decode(ReportLicenseHeld, held, state=_HELD[which])
    return ReportLicenseNone(state="rejected" if which == "rejected" else "none")


def read_reporting(message: Any) -> Reporting:
    """What the wire's Reporting says."""
    report = decode(UsageReport, message.next, license=_license(message.next.license))
    return decode(Reporting, message, next=report if message.HasField("next") else None)
