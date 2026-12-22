from __future__ import annotations

import asyncio

import pytest

import virtax


def test_issuer(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        listed = client.issuer.list()
        assert listed.default == "letsencrypt-http"
        assert [one.name for one in listed.issuers] == [
            "internal",
            "letsencrypt-dns",
            "letsencrypt-http",
            "letsencrypt",
        ]
        internal, dns, _, both = listed.issuers
        assert internal == virtax.Ca(name="internal", certificate="-----BEGIN CERTIFICATE-----", days=90)
        assert dns == virtax.Acme(
            name="letsencrypt-dns",
            directory="https://acme-v02.api.letsencrypt.org/directory",
            email=None,
            account=None,
            challenges=("dns-01",),
        )
        assert isinstance(both, virtax.Acme) and both.challenges == ("http-01", "dns-01")

        got = client.issuer.get("internal")
        assert got == virtax.IssuerAnswer(issuer=internal, default=False)
        assert client.issuer.get(internal) == got
        with pytest.raises(virtax.Missing) as missing:
            client.issuer.get("nobody")
        assert isinstance(missing.value.failure, virtax.NoSuchIssuer) and missing.value.failure.issuer == "nobody"


def test_asyncio_issuer(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="vk_test") as client:
            match (await client.issuer.get("internal")).issuer:
                case virtax.Ca(days=days):
                    assert days == 90
                case other:
                    raise AssertionError(other)
            assert len((await client.issuer.list()).issuers) == 4

    asyncio.run(run())
