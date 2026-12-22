from __future__ import annotations

import asyncio

import pytest

import virtax


def test_networks(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        made = client.network.create(name="back", labels={"tier": "db"}, tags=["private"])
        assert made.id.startswith("net") and made.name == "back" and made.extern is None and made.range is None
        assert client.network.get(made) == made
        assert made.id in [one.id for one in client.network.list(labels={"tier": "db"})]
        assert client.network.update(made, name="backend").name == "backend"
        with pytest.raises(virtax.Conflict) as refused:
            client.network.update(made, extern=virtax.EvpnChange(import_=["65000:1"]))
        assert isinstance(refused.value.failure, virtax.NotConnected)
        assert client.network.remove(made) == made.id
        with pytest.raises(virtax.Missing) as missing:
            client.network.get(made.id)
        assert isinstance(missing.value.failure, virtax.NoSuchNetwork)


def test_connected_network(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        evpn = virtax.Evpn(vni=10100, import_=["65000:100"], export=["65000:101"])
        with pytest.raises(virtax.Invalid) as no_range:
            client.network.create(extern=evpn)
        assert isinstance(no_range.value.failure, virtax.NoRangeGiven)
        with pytest.raises(virtax.Invalid) as no_vni:
            client.network.create(range="192.168.50.0/24", extern=virtax.Evpn(vni=0, import_=["1:1"], export=["1:1"]))
        assert isinstance(no_vni.value.failure, virtax.NotAVni)
        made = client.network.create(range="192.168.50.0/24", extern=evpn)
        assert made.range == "192.168.50.0/24"
        match made.extern:
            case virtax.EvpnSeen(vni=10100, import_=imported, export=exported, routes=routes, sessions=sessions):
                assert imported == ("65000:100",) and exported == ("65000:101",)
                assert routes == virtax.Routes(learned=0, announced=0) and sessions == virtax.Sessions(up=0, of=0)
            case other:
                raise AssertionError(other)
        changed = client.network.update(made, extern=virtax.EvpnChange(export=["65000:102", "65000:103"]))
        assert changed.extern is not None
        assert changed.extern.import_ == ("65000:100",) and changed.extern.export == ("65000:102", "65000:103")
        with pytest.raises(virtax.Invalid) as empty:
            client.network.update(made, extern=virtax.EvpnChange(import_=[]))
        assert isinstance(empty.value.failure, virtax.NoTargets)
        with pytest.raises(ValueError, match="cannot be more than"):
            client.network.create(range="192.168.60.0/24", extern=virtax.Evpn(vni=1 << 32, import_=[], export=[]))
        assert client.network.remove(made) == made.id


def test_asyncio_network(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="vk_test") as client:
            made = await client.network.create()
            assert (await client.network.get(made.id)).id == made.id
            assert await client.network.remove(made.id) == made.id

    asyncio.run(run())
