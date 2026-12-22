"""What client.certificate takes and answers."""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime
from typing import ClassVar, Literal

from .._ids import CertificateId, HostName
from .secret import SecretRef

__all__ = ["Certificate", "CertificateSource", "CertificateState", "FromIssuer", "FromSecrets"]

CertificateState = Literal["pending", "issued", "failed", "expired"]
"""pending: being got from its issuer for the first time; issued: valid, and shown wherever it is used; failed: the
issuer would not give it, and why says what went wrong; expired: it ran out before a new one came."""


@dataclass(frozen=True, slots=True, kw_only=True)
class FromSecrets:
    """Made elsewhere: the cluster never changes it, and its names are read from it. It is renewed by setting the two
    secrets anew."""

    wire: ClassVar[str] = "secrets"
    certificate: SecretRef
    key: SecretRef


@dataclass(frozen=True, slots=True, kw_only=True)
class FromIssuer:
    """The cluster gets it from the issuer, and gets a new one before it runs out. Given where a host takes a
    certificate, a certificate for the host's name in DNS issued from this issuer."""

    wire: ClassVar[str] = "issuer"
    issuer: str


CertificateSource = FromSecrets | FromIssuer
"""Where a certificate comes from."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Certificate:
    """What an ingress node shows for a host's name when it ends TLS; never its key.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    id: CertificateId
    hostnames: tuple[HostName, ...]
    """The names in DNS it covers; it covers a host when it has the host's name in DNS, or a wildcard that covers
    it."""
    source: CertificateSource = field(metadata={"oneof": "source"})
    state: CertificateState | str
    why: str | None
    """Why it failed, in the authority's words where it gave any."""
    expires: datetime | None
    name: str | None
    """What a person calls the thing. Any number of things can have the same name: only the id tells them apart."""
    labels: dict[str, str]
    tags: tuple[str, ...]
    made: datetime
    """When the thing was made."""
