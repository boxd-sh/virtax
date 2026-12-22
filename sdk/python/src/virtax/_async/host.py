"""The hosts the cluster serves names in DNS at: client.host."""

from __future__ import annotations

import builtins
from collections.abc import Mapping, Sequence

from virtax import _given
from virtax._common import describe, matching, ref
from virtax._convert import decode, given
from virtax._ids import AddressBlock, CertificateId, HostName, MachineId
from virtax._proto.virtax.cluster import ingress_pb2
from virtax._proto.virtax.control import host_pb2
from virtax._types.certificate import Certificate, FromIssuer
from virtax._types.host import Host, HostTarget, Mode

from ._wire import AsyncWire, Method
from .port import allowing

_HOST = "virtax.control.host.Host"
CREATE = Method(_HOST, "Create", host_pb2.CreateRequest, ingress_pb2.Host)
GET = Method(_HOST, "Get", host_pb2.GetRequest, ingress_pb2.Host)
LIST = Method(_HOST, "List", host_pb2.ListRequest, host_pb2.ListAnswer)
UPDATE = Method(_HOST, "Update", host_pb2.UpdateRequest, ingress_pb2.Host)
POINT = Method(_HOST, "Point", host_pb2.PointRequest, ingress_pb2.Host)
CERTIFY = Method(_HOST, "Certify", host_pb2.CertifyRequest, ingress_pb2.Host)
ALLOW = Method(_HOST, "Allow", host_pb2.AllowRequest, ingress_pb2.Host)
PROXY_PROTOCOL = Method(_HOST, "ProxyProtocol", host_pb2.ProxyProtocolRequest, ingress_pb2.Host)
READY = Method(_HOST, "Ready", host_pb2.ReadyRequest, ingress_pb2.Host)
REMOVE = Method(_HOST, "Remove", host_pb2.RemoveRequest, host_pb2.RemoveAnswer)

HostRef = Host | str
"""A host, as the SDK gave it or by its id."""

CertificateChoice = Certificate | CertificateId | str | FromIssuer
"""The certificate a host shows: a certificate, as the SDK gave it or by its id, or one issued for the host's name in
DNS from an issuer."""


def _choose(choice: host_pb2.CertificateChoice, certificate: CertificateChoice) -> None:
    if isinstance(certificate, FromIssuer):
        choice.issuer = _given.text("certificate.issuer", certificate.issuer)
    else:
        choice.certificate = ref(certificate, "certificate")


class AsyncHosts:
    """The hosts the cluster serves names in DNS at: each gives a name to a port of a machine, and the outside reaches
    the machine by that name on ports 80 and 443 of every address of the ranges for hosts."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def create(
        self,
        hostname: HostName | str,
        *,
        mode: Mode | None = None,
        to: HostTarget | None = None,
        certificate: CertificateChoice | None = None,
        from_: Sequence[AddressBlock | str] | None = None,
        proxy_protocol: bool | None = None,
        wakes: bool | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> Host:
        """A new host that sends its connections to `to`, or nowhere when that is not given: it then has its name in
        DNS and its certificate, and answers as for a machine that does not answer until it is pointed at one. Its
        mode is http unless said. Unless it passes TLS through, it shows `certificate` when that names a certificate;
        otherwise a certificate for its name in DNS is issued, from the issuer given or else from the default issuer of
        the configuration, and kept with the host: it goes when the host goes."""
        request = host_pb2.CreateRequest(hostname=_given.text("hostname", hostname))
        given(request, "mode", "mode", Mode, mode)
        given(request, "to", "to", HostTarget, to)
        if certificate is not None:
            _choose(request.certificate, certificate)
        allowing(request, from_)
        if proxy_protocol is not None:
            request.proxy_protocol = _given.flag("proxy_protocol", proxy_protocol)
        if wakes is not None:
            request.wakes = _given.flag("wakes", wakes)
        describe(request.described, name, labels, tags)
        return decode(Host, await self._wire.unary(CREATE, request))

    async def get(self, host: HostRef) -> Host:
        """One host, as this node's repository has it."""
        return decode(Host, await self._wire.unary(GET, host_pb2.GetRequest(host=ref(host, "host"))))

    async def list(
        self,
        *,
        machine: MachineId | str | None = None,
        certificate: Certificate | CertificateId | str | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> builtins.list[Host]:
        """Every host, or those that point at one machine, or those that show one certificate; fewer when the request
        narrows the list to those of this very name, every one of these labels and every one of these tags."""
        request = host_pb2.ListRequest()
        if machine is not None:
            request.machine = ref(machine, "machine")
        if certificate is not None:
            request.certificate = ref(certificate, "certificate")
        matching(request.matching, name, labels, tags)
        answer = await self._wire.unary(LIST, request)
        return [decode(Host, one) for one in answer.hosts]

    async def update(
        self,
        host: HostRef,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> Host:
        """HOST's name, labels or tags, each as given; what is not given stays as it is."""
        request = host_pb2.UpdateRequest(host=ref(host, "host"))
        describe(request.described, name, labels, tags)
        return decode(Host, await self._wire.unary(UPDATE, request))

    async def point(self, host: HostRef, *, to: HostTarget | None = None) -> Host:
        """HOST's connections go to `to` from now on, or nowhere when it is not given; the connections to where it
        pointed before are cut. A host is never pointed at a machine whose first net is on a connected network
        (NetConnected)."""
        request = host_pb2.PointRequest(host=ref(host, "host"))
        given(request, "to", "to", HostTarget, to)
        return decode(Host, await self._wire.unary(POINT, request))

    async def certify(self, host: HostRef, certificate: CertificateChoice) -> Host:
        """HOST shows another certificate from now on, without cutting a connection; a certificate that was issued for
        this host alone goes when the host shows another."""
        request = host_pb2.CertifyRequest(host=ref(host, "host"))
        _choose(request.certificate, certificate)
        return decode(Host, await self._wire.unary(CERTIFY, request))

    async def allow(self, host: HostRef, *, from_: Sequence[AddressBlock | str] | None = None) -> Host:
        """Only callers from `from_` reach HOST from now on, or everyone when it is not given; a connection from a
        caller it no longer allows is cut."""
        request = host_pb2.AllowRequest(host=ref(host, "host"))
        allowing(request, from_)
        return decode(Host, await self._wire.unary(ALLOW, request))

    async def proxy_protocol(self, host: HostRef, on: bool) -> Host:
        """HOST's new connections to the machine start with the PROXY protocol's header, or do not; the connections
        that are open stay as they are."""
        request = host_pb2.ProxyProtocolRequest(host=ref(host, "host"), on=_given.flag("on", on))
        return decode(Host, await self._wire.unary(PROXY_PROTOCOL, request))

    async def ready(self, host: HostRef) -> Host:
        """HOST once it is ready, however long that takes."""
        return decode(Host, await self._wire.unary(READY, host_pb2.ReadyRequest(host=ref(host, "host"))))

    async def remove(self, host: HostRef) -> str:
        """Removes HOST, with its records and the certificate that was issued for it alone; the connections through it
        are cut. Answers the id of the host removed."""
        answer = await self._wire.unary(REMOVE, host_pb2.RemoveRequest(host=ref(host, "host")))
        return answer.removed
