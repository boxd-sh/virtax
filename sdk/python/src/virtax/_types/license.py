"""What client.license takes and answers."""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime
from typing import Any, Literal

from .._convert import decode
from .._ids import ClusterId, LicenseId

__all__ = [
    "Feature",
    "License",
    "LicenseHeld",
    "LicenseNone",
    "LicenseRejected",
    "LicenseSeen",
    "Licensed",
    "Rejection",
    "Terms",
]

Feature = Literal["usage-reports-opt-out"]
"""Something a license adds. usage-reports-opt-out: the cluster's configuration may turn off the usage reports the
cluster sends boxd. A feature the build that reads the license does not know is passed over."""
Terms = Literal["noncommercial", "small-company", "evaluation", "commercial"]
Rejection = Literal[
    "not-a-license",
    "newer-format",
    "unknown-key",
    "bad-signature",
    "other-cluster",
    "bad-dates",
    "unbound-evaluation",
]


@dataclass(frozen=True, slots=True, kw_only=True)
class License:
    """What a license names, read from its text and believed only once the text's signature holds.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    id: LicenseId
    licensee: str
    """Whom boxd gave the license to, in the words boxd wrote into it."""
    issued: datetime
    expires: datetime
    """The last instant the license stands as it was issued: it has expired from the instant after."""
    grace: int
    """For how many days after it expires the license still stands as before; none when 0, and never more than 30."""
    terms: Terms | str | None
    cluster: ClusterId | None
    """The one cluster the license is for, when boxd bound it to one; it is for any cluster when not there."""
    features: tuple[Feature | str, ...]
    """The features it names that this build knows."""


@dataclass(frozen=True, slots=True, kw_only=True)
class LicenseNone:
    """No license is installed."""


@dataclass(frozen=True, slots=True, kw_only=True)
class LicenseHeld:
    """A license is installed and its text holds: valid, when it expires in more than 30 days; expiring-soon, when
    within 30 days (a license issued for 30 days or fewer is so from its first day); grace, when it has expired and its
    days of grace have not passed; expired, when they have.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    state: Literal["valid", "expiring-soon", "grace", "expired"] | str
    license: License


@dataclass(frozen=True, slots=True, kw_only=True)
class LicenseRejected:
    """A license is installed, and the build of the node that answers does not take its text. Nothing the text names
    is believed then.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    why: Rejection | str


Licensed = LicenseNone | LicenseHeld | LicenseRejected
"""How the cluster stands with its license, as the node that answers tells it."""


@dataclass(frozen=True, slots=True, kw_only=True)
class LicenseSeen:
    cluster: ClusterId | None
    """The cluster's id; not there only in a cluster made before clusters had one, until it is given one."""
    state: Licensed


_HELD: dict[str, Literal["valid", "expiring-soon", "grace", "expired"]] = {
    "valid": "valid",
    "expiring_soon": "expiring-soon",
    "grace": "grace",
    "expired": "expired",
}


def read_license_seen(message: Any) -> LicenseSeen:
    """How the cluster stands with its license, as the wire's LicenseSeen has it."""
    which = message.WhichOneof("state")
    state: Licensed
    if which in _HELD:
        state = LicenseHeld(state=_HELD[which], license=decode(License, getattr(message, which).license))
    elif which == "rejected":
        state = decode(LicenseRejected, message.rejected)
    else:
        state = LicenseNone()
    return LicenseSeen(cluster=ClusterId(message.cluster) if message.HasField("cluster") else None, state=state)
