from __future__ import annotations

import asyncio

import pytest

import virtax
from virtax._proto.virtax.control import secret_pb2
from virtax._proto.virtax.machine import model_pb2
from virtax._sync._wire import Method

_STORE = Method("virtax.control.secret.Secret", "CreateStore", secret_pb2.CreateStoreRequest, model_pb2.SecretStore)

CERTIFICATE = b"""-----BEGIN CERTIFICATE-----
MIIBcjCCASSgAwIBAgIUfUdGwyQaxMVOtPImee7uPx1xIxUwBQYDK2VwMBgxFjAU
BgNVBAMMDWdpdmVuLmV4YW1wbGUwIBcNMjYxMjIyMTcxMDU3WhgPMjEyNjExMjgx
NzEwNTdaMBgxFjAUBgNVBAMMDWdpdmVuLmV4YW1wbGUwKjAFBgMrZXADIQAdoUtv
0OEuFbymUhy/i7ujjJMNV/rXjcbNQjXsgVPdtaN+MHwwHQYDVR0OBBYEFAoFvw+F
XBpsTJg+SMGUlgHUC6naMB8GA1UdIwQYMBaAFAoFvw+FXBpsTJg+SMGUlgHUC6na
MA8GA1UdEwEB/wQFMAMBAf8wKQYDVR0RBCIwIIINZ2l2ZW4uZXhhbXBsZYIPKi5n
aXZlbi5leGFtcGxlMAUGAytlcANBAMQqisI0rF3RFtLfa0AVg4aaI8FkWlMsaffW
u+OkMVABBLOZiYxwetBAzNKRf9Buh5EADCOq7PvOb62ROwHXaQw=
-----END CERTIFICATE-----
"""
KEY = b"""-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIL5cz/FOCkw4R/q4ltebeVpJPu/7/KKm6NuQHzAa1ulQ
-----END PRIVATE KEY-----
"""
"""A certificate made for these tests alone, for given.example and *.given.example, and its key."""


def test_certificate(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        issued = client.certificate.issue(["a.cert.example", "b.cert.example"], "internal", name="c", labels={"a": "b"})
        assert issued.hostnames == ("a.cert.example", "b.cert.example")
        assert issued.source == virtax.FromIssuer(issuer="internal")
        assert issued.state == "issued" and issued.why is None and issued.expires is not None
        assert issued.name == "c" and issued.labels == {"a": "b"}

        store = client._wire.unary(_STORE, secret_pb2.CreateStoreRequest(secrets={"crt": CERTIFICATE, "key": KEY})).id
        pair = (virtax.SecretRef(store=store, name="crt"), virtax.SecretRef(store=store, name="key"))
        given = client.certificate.given(*pair, tags=["given"])
        assert given.hostnames == ("given.example", "*.given.example")
        match given.source:
            case virtax.FromSecrets(certificate=certificate, key=key):
                assert (certificate, key) == pair
            case other:
                raise AssertionError(other)

        assert client.certificate.get(issued) == issued
        assert client.certificate.ready(issued.id) == issued
        assert client.certificate.renew(issued) == issued
        assert {one.id for one in client.certificate.list(issuer="internal", labels={"a": "b"})} == {issued.id}
        assert {one.id for one in client.certificate.list(covering="x.given.example")} == {given.id}
        assert client.certificate.update(given, name="theirs").name == "theirs"
        assert client.certificate.remove(given) == given.id
        assert client.certificate.remove(issued.id) == issued.id

        with pytest.raises(virtax.Missing) as missing:
            client.certificate.get(issued)
        assert isinstance(missing.value.failure, virtax.NoSuchCertificate)
        assert missing.value.failure.certificate == issued.id
        with pytest.raises(virtax.Missing) as no_issuer:
            client.certificate.issue(["a.example"], "nobody")
        assert isinstance(no_issuer.value.failure, virtax.NoSuchIssuer)
        with pytest.raises(virtax.Invalid) as wildcard:
            client.certificate.issue(["*.a.example"], "letsencrypt-http")
        assert isinstance(wildcard.value.failure, virtax.CannotProveWildcard)
        assert wildcard.value.failure.hostname == "*.a.example"


def test_certificate_given_refused(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        store = client._wire.unary(_STORE, secret_pb2.CreateStoreRequest(secrets={"crt": CERTIFICATE, "key": KEY})).id
        pair = (virtax.SecretRef(store=store, name="crt"), virtax.SecretRef(store=store, name="key"))
        with pytest.raises(virtax.Invalid) as not_one:
            client.certificate.given(pair[1], pair[0])
        assert isinstance(not_one.value.failure, virtax.NotACertificate) and not_one.value.failure.key == pair[0]
        with pytest.raises(virtax.Missing) as no_secret:
            client.certificate.given(virtax.SecretRef(store=store, name="none"), pair[1])
        assert isinstance(no_secret.value.failure, virtax.NoSuchSecret)


def test_certificate_refused_before_sent(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        with pytest.raises(TypeError, match="certificate"):
            client.certificate.given("sto_x/crt", virtax.SecretRef(store="sto_x", name="key"))  # type: ignore[arg-type]
        with pytest.raises(TypeError, match="hostnames"):
            client.certificate.issue("a.example", "internal")


def test_asyncio_certificate(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="vk_test") as client:
            made = await client.certificate.issue(["async.cert.example"], "internal")
            assert (await client.certificate.get(made.id)).state == "issued"
            assert await client.certificate.remove(made) == made.id

    asyncio.run(run())
