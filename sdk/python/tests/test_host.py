from __future__ import annotations

import asyncio

import pytest

import virtax

from .test_port import machine_with_net


def test_host(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        machine = machine_with_net(client)
        zone = client.zone.create("hosts.example")
        made = client.host.create(
            "app.hosts.example",
            to=virtax.HostTarget(machine=machine, port=8080),
            certificate=virtax.FromIssuer(issuer="internal"),
            from_=["192.0.2.0/24"],
            proxy_protocol=True,
            wakes=True,
            name="app",
            labels={"a": "b"},
            tags=["t"],
        )
        assert made.hostname == "app.hosts.example" and made.mode == "http"
        assert made.to == virtax.HostTarget(machine=machine, port=8080)
        assert made.certificate is not None and made.from_ == ("192.0.2.0/24",)
        assert made.proxy_protocol is True and made.wakes is True
        assert made.dns == virtax.ByCluster(zone=zone.id)
        assert made.resolves and made.ready and made.name == "app"
        elsewhere = client.host.create("www.elsewhere.example", mode="pass")
        assert elsewhere.mode == "pass" and elsewhere.certificate is None and elsewhere.to is None
        assert elsewhere.proxy_protocol is None and elsewhere.wakes is False
        match elsewhere.dns:
            case virtax.ByOwner(addresses=addresses):
                assert addresses == ("203.0.113.10",)
            case other:
                raise AssertionError(other)

        assert client.host.get(made) == made
        assert client.host.ready(made.id) == made
        assert {one.id for one in client.host.list(machine=machine)} == {made.id}
        assert {one.id for one in client.host.list(certificate=made.certificate)} == {made.id}
        assert {one.id for one in client.host.list(labels={"a": "b"})} == {made.id}

        assert client.host.update(made, tags=["u"]).tags == ("u",)
        assert client.host.point(made).to is None
        assert client.host.point(made, to=virtax.HostTarget(machine=machine, port=80)).to == virtax.HostTarget(
            machine=machine, port=80
        )
        assert client.host.allow(made).from_ == ()
        assert client.host.proxy_protocol(made, False).proxy_protocol is False
        issued = client.certificate.issue(["app.hosts.example"], "internal")
        assert client.host.certify(made, issued).certificate == issued.id
        anew = client.host.certify(made, virtax.FromIssuer(issuer="internal")).certificate
        assert anew is not None and anew != issued.id
        assert client.host.remove(made) == made.id
        assert client.host.remove(elsewhere.id) == elsewhere.id

        with pytest.raises(virtax.Missing) as missing:
            client.host.get(made)
        assert isinstance(missing.value.failure, virtax.NoSuchHost) and missing.value.failure.host == made.id
        client.host.create("taken.example", mode="pass")
        with pytest.raises(virtax.Conflict) as taken:
            client.host.create("taken.example", mode="pass")
        assert isinstance(taken.value.failure, virtax.HostNameTaken) and taken.value.failure.hostname == "taken.example"
        with pytest.raises(virtax.Invalid) as unneeded:
            client.host.create("pass.example", mode="pass", certificate=issued)
        assert isinstance(unneeded.value.failure, virtax.Unneeded)
        with pytest.raises(virtax.Missing) as no_issuer:
            client.host.create("x.example", certificate=virtax.FromIssuer(issuer="nobody"))
        assert isinstance(no_issuer.value.failure, virtax.NoSuchIssuer) and no_issuer.value.failure.issuer == "nobody"
        with pytest.raises(virtax.Invalid) as uncovered:
            client.host.create("other.example", certificate=issued)
        assert isinstance(uncovered.value.failure, virtax.NotCovered)
        with pytest.raises(virtax.Invalid) as wildcard:
            client.host.create("*.wild.example")
        assert isinstance(wildcard.value.failure, virtax.CannotProveWildcard)


def test_asyncio_host(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="vk_test") as client:
            made = await client.host.create("async.example", mode="tls")
            assert (await client.host.get(made.id)).mode == "tls"
            assert await client.host.remove(made) == made.id

    asyncio.run(run())
