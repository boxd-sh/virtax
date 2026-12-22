"""What client.issuer takes and answers."""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import ClassVar, Literal

from google.protobuf.message import Message

from .._convert import decode

__all__ = ["Acme", "AcmeAccount", "Ca", "Challenge", "IssuerAnswer", "IssuerSeen", "IssuersAnswer"]

Challenge = Literal["http-01", "dns-01"]
"""http-01: the authority asks for a file on port 80 of each name, and the ingress nodes answer it; dns-01: it asks for
a TXT record under each name, and the cluster puts it in the zone the name is in."""


@dataclass(frozen=True, slots=True, kw_only=True)
class Ca:
    """A certificate authority whose certificate and key the cluster holds: it signs a certificate at once, for names
    the outside need not trust."""

    wire: ClassVar[str] = "ca"
    name: str
    certificate: str
    """Its certificate, in PEM."""
    days: int | None
    """How long each certificate it signs lasts, in days; 90 when not given."""


@dataclass(frozen=True, slots=True, kw_only=True)
class AcmeAccount:
    """The account made with the authority first, which the one the cluster makes is bound to (an external account
    binding); never its key."""

    key_id: str


@dataclass(frozen=True, slots=True, kw_only=True)
class Acme:
    """An ACME certificate authority, such as Let's Encrypt.

    A word of the API this SDK does not know, as a newer cluster may send, is given as the number it is sent as,
    in text ("7"); the wire's first value, where the wire names it so, as "unspecified".
    """

    wire: ClassVar[str] = "acme"
    name: str
    directory: str
    """The address of the authority's ACME directory."""
    email: str | None
    account: AcmeAccount | None
    challenges: tuple[Challenge | str, ...]
    """The ways this issuer may prove a name, one of them or both. With both, each certificate is proven over DNS when
    every name of it lies in a zone that is handed to the cluster, which a wildcard needs, and over HTTP otherwise."""


IssuerSeen = Ca | Acme
"""An issuer as the control API shows it: never a key."""


@dataclass(frozen=True, slots=True, kw_only=True)
class IssuerAnswer:
    """One issuer, and whether hosts get it when they name none."""

    issuer: IssuerSeen
    default: bool
    """Whether hosts get this issuer when they name none."""


@dataclass(frozen=True, slots=True, kw_only=True)
class IssuersAnswer:
    """Every issuer in the configuration, and which one hosts get when they name none."""

    issuers: tuple[IssuerSeen, ...]
    default: str | None


@dataclass(frozen=True, slots=True, kw_only=True)
class _Seen:
    kind: IssuerSeen = field(metadata={"oneof": "kind"})


def seen(message: Message) -> IssuerSeen:
    """The issuer a virtax.cluster.IssuerSeen message holds, of whichever kind it is."""
    return decode(_Seen, message).kind
