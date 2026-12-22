from __future__ import annotations

import asyncio

import pytest

import virtax

from .test_port import machine_with_net

KEY = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBn0kqVJmx3nW1Oth0N1Jm5Ey0ZgP4sB8X+5Q2Lr6aQq test"


def test_gateway(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        machine = machine_with_net(client)
        made = client.gateway.create(
            "public",
            port=virtax.PortRange(from_=5000, to=5100),
            to=machine,
            from_=["192.0.2.0/24"],
            keys=[virtax.GatewayKey(key=KEY, users=("root",), name="mine")],
            name="ssh",
            labels={"a": "b"},
        )
        assert made.range == "public" and 5000 <= made.port <= 5100 and made.held == "ingress-1"
        assert made.to == machine and made.from_ == ("192.0.2.0/24",)
        assert made.host_key == virtax.HostKey(key="ssh-ed25519 AAAAfake", fingerprint="SHA256:fake")
        (first,) = made.keys
        assert (first.key, first.users, first.name) == (KEY, ("root",), "mine")
        bare = client.gateway.create("public", address="198.51.100.2", port=6000)
        assert (bare.address, bare.port, bare.to, bare.keys, bare.from_) == ("198.51.100.2", 6000, None, (), ())

        assert client.gateway.get(made) == made
        assert {one.id for one in client.gateway.list(machine=machine)} == {made.id}
        assert {one.id for one in client.gateway.list(range="public", labels={"a": "b"})} == {made.id}
        assert client.gateway.update(made, name="renamed").name == "renamed"
        assert client.gateway.point(made).to is None
        assert client.gateway.point(made, to=machine).to == machine
        assert client.gateway.allow(made).from_ == ()
        second = client.gateway.authorize(made, KEY, users=["ada"], name="second", tags=["t"])
        assert (second.key, second.users, second.name, second.tags) == (KEY, ("ada",), "second", ("t",))
        assert [one.id for one in client.gateway.get(made).keys] == [first.id, second.id]
        assert client.gateway.revoke(made, second) == second.id
        assert [one.id for one in client.gateway.get(made.id).keys] == [first.id]
        assert client.gateway.remove(made) == made.id
        assert client.gateway.remove(bare.id) == bare.id

        with pytest.raises(virtax.Missing) as missing:
            client.gateway.get(made)
        assert isinstance(missing.value.failure, virtax.NoSuchGateway) and missing.value.failure.gateway == made.id
        with pytest.raises(virtax.Invalid) as not_a_key:
            client.gateway.create("public", keys=[virtax.GatewayKey(key="not a key")])
        assert isinstance(not_a_key.value.failure, virtax.NotAKey)
        with pytest.raises(virtax.Missing) as no_range:
            client.gateway.create("nowhere")
        assert isinstance(no_range.value.failure, virtax.NoSuchRange)
        with pytest.raises(virtax.Invalid) as not_in_range:
            client.gateway.create("public", address="192.0.2.1")
        assert isinstance(not_in_range.value.failure, virtax.NotInRange)
        assert not_in_range.value.failure.address == "192.0.2.1"
        client.gateway.create("public", address="198.51.100.3", port=7000)
        with pytest.raises(virtax.Conflict) as taken:
            client.gateway.create("public", address="198.51.100.3", port=7000)
        assert isinstance(taken.value.failure, virtax.PortTaken) and taken.value.failure.port == 7000


def test_asyncio_gateway(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="vk_test") as client:
            made = await client.gateway.create("public")
            key = await client.gateway.authorize(made.id, KEY)
            assert key.users == ()
            assert await client.gateway.revoke(made, key.id) == key.id
            assert await client.gateway.remove(made) == made.id

    asyncio.run(run())
