"""The certificates of the cluster: client.certificate."""

from __future__ import annotations

import builtins
from collections.abc import Mapping, Sequence

from virtax import _given
from virtax._common import describe, matching, ref
from virtax._convert import decode, encode, given
from virtax._ids import HostName
from virtax._proto.virtax.cluster import ingress_pb2
from virtax._proto.virtax.control import certificate_pb2
from virtax._types.certificate import Certificate
from virtax._types.issuer import IssuerSeen
from virtax._types.secret import SecretRef

from ._wire import AsyncWire, Method

_CERTIFICATE = "virtax.control.certificate.Certificate"
GIVEN = Method(_CERTIFICATE, "Given", certificate_pb2.GivenRequest, ingress_pb2.Certificate)
ISSUE = Method(_CERTIFICATE, "Issue", certificate_pb2.IssueRequest, ingress_pb2.Certificate)
GET = Method(_CERTIFICATE, "Get", certificate_pb2.GetRequest, ingress_pb2.Certificate)
LIST = Method(_CERTIFICATE, "List", certificate_pb2.ListRequest, certificate_pb2.ListAnswer)
UPDATE = Method(_CERTIFICATE, "Update", certificate_pb2.UpdateRequest, ingress_pb2.Certificate)
READY = Method(_CERTIFICATE, "Ready", certificate_pb2.ReadyRequest, ingress_pb2.Certificate)
RENEW = Method(_CERTIFICATE, "Renew", certificate_pb2.RenewRequest, ingress_pb2.Certificate)
REMOVE = Method(_CERTIFICATE, "Remove", certificate_pb2.RemoveRequest, certificate_pb2.RemoveAnswer)

CertificateRef = Certificate | str
"""A certificate, as the SDK gave it or by its id."""


def _issuer(issuer: IssuerSeen | str, field: str) -> str:
    return _given.text(field, issuer if isinstance(issuer, str) else issuer.name)


def _secret(field: str, secret: SecretRef) -> SecretRef:
    if not isinstance(secret, SecretRef):
        raise TypeError(f"{field} must be a SecretRef, not {secret!r}")
    return secret


class AsyncCertificates:
    """The certificates of the cluster: what an ingress node shows for a host's name when it ends TLS."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def given(
        self,
        certificate: SecretRef,
        key: SecretRef,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> Certificate:
        """A certificate made elsewhere, from the two secrets; the names in DNS it covers are read from it. The
        CERTIFICATE secret holds the certificate and then its chain, in PEM; the KEY secret holds the key of that first
        certificate, not encrypted."""
        request = certificate_pb2.GivenRequest()
        request.certificate.SetInParent()
        encode(request.certificate, _secret("certificate", certificate), "certificate.")
        request.key.SetInParent()
        encode(request.key, _secret("key", key), "key.")
        describe(request.described, name, labels, tags)
        return decode(Certificate, await self._wire.unary(GIVEN, request))

    async def issue(
        self,
        hostnames: Sequence[HostName | str],
        issuer: IssuerSeen | str,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> Certificate:
        """A certificate for HOSTNAMES, at least one, that the cluster gets from ISSUER and keeps getting anew; it
        answers at once, pending."""
        request = certificate_pb2.IssueRequest(issuer=_issuer(issuer, "issuer"))
        given(request, "hostnames", "hostnames", tuple[str, ...], hostnames)
        describe(request.described, name, labels, tags)
        return decode(Certificate, await self._wire.unary(ISSUE, request))

    async def get(self, certificate: CertificateRef) -> Certificate:
        """One certificate, as this node's repository has it; never its key."""
        request = certificate_pb2.GetRequest(certificate=ref(certificate, "certificate"))
        return decode(Certificate, await self._wire.unary(GET, request))

    async def list(
        self,
        *,
        issuer: IssuerSeen | str | None = None,
        covering: str | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> builtins.list[Certificate]:
        """Every certificate, or those from one issuer, or those that cover a name in DNS, exactly or by a wildcard;
        fewer when the request narrows the list to those of this very name, every one of these labels and every one of
        these tags."""
        request = certificate_pb2.ListRequest()
        if issuer is not None:
            request.issuer = _issuer(issuer, "issuer")
        if covering is not None:
            request.covering = _given.text("covering", covering)
        matching(request.matching, name, labels, tags)
        answer = await self._wire.unary(LIST, request)
        return [decode(Certificate, one) for one in answer.certificates]

    async def update(
        self,
        certificate: CertificateRef,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> Certificate:
        """CERTIFICATE's name, labels or tags, each as given; what is not given stays as it is."""
        request = certificate_pb2.UpdateRequest(certificate=ref(certificate, "certificate"))
        describe(request.described, name, labels, tags)
        return decode(Certificate, await self._wire.unary(UPDATE, request))

    async def ready(self, certificate: CertificateRef) -> Certificate:
        """CERTIFICATE once it is issued or has failed, however long that takes."""
        request = certificate_pb2.ReadyRequest(certificate=ref(certificate, "certificate"))
        return decode(Certificate, await self._wire.unary(READY, request))

    async def renew(self, certificate: CertificateRef) -> Certificate:
        """The cluster gets CERTIFICATE anew from its issuer now."""
        request = certificate_pb2.RenewRequest(certificate=ref(certificate, "certificate"))
        return decode(Certificate, await self._wire.unary(RENEW, request))

    async def remove(self, certificate: CertificateRef) -> str:
        """Removes a certificate no host shows. Answers the id of the certificate removed."""
        request = certificate_pb2.RemoveRequest(certificate=ref(certificate, "certificate"))
        answer = await self._wire.unary(REMOVE, request)
        return answer.removed
