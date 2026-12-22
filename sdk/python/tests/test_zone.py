from __future__ import annotations

import asyncio
from datetime import timedelta

import pytest

import virtax


def test_zone(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        made = client.zone.create("zone.example", name="z", labels={"a": "b"}, tags=["t"])
        assert made.domain == "zone.example" and made.name == "z" and made.records == ()
        assert made.name_servers == ("ns1.virtax.example", "ns2.virtax.example") and not made.delegated

        assert client.zone.get(made) == made
        assert {one.id for one in client.zone.list(labels={"a": "b"})} == {made.id}
        assert client.zone.update(made, name="renamed").name == "renamed"

        kept = client.zone.set(made, name="www.zone.example", kind="a", values=["192.0.2.1"])
        assert kept.records == (
            virtax.DnsRecord(
                name="www.zone.example", kind="a", values=("192.0.2.1",), ttl=timedelta(minutes=5), by="caller"
            ),
        )
        hour = client.zone.set(made.id, name="zone.example", kind="txt", values=["v=1"], ttl=timedelta(hours=1))
        assert {(one.kind, one.ttl) for one in hour.records} == {
            ("a", timedelta(minutes=5)),
            ("txt", timedelta(hours=1)),
        }
        assert [one.kind for one in client.zone.unset(made, name="www.zone.example", kind="a").records] == ["txt"]
        assert client.zone.remove(made) == made.id

        with pytest.raises(virtax.Missing) as missing:
            client.zone.get(made)
        assert isinstance(missing.value.failure, virtax.NoSuchZone) and missing.value.failure.zone == made.id
        other = client.zone.create("taken.example")
        with pytest.raises(virtax.Conflict) as taken:
            client.zone.create("sub.taken.example")
        assert isinstance(taken.value.failure, virtax.ZoneTaken) and taken.value.failure.zone == other.id
        with pytest.raises(virtax.Invalid) as no_ttl:
            client.zone.set(other, name="taken.example", kind="a", values=["192.0.2.1"], ttl=timedelta(0))
        assert isinstance(no_ttl.value.failure, virtax.NotGiven) and no_ttl.value.failure.field == "ttl"


def test_zone_no_such_record(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        zone = client.zone.create("empty.example")
        with pytest.raises(virtax.Missing) as missing:
            client.zone.unset(zone, name="www.empty.example", kind="a")
        assert isinstance(missing.value.failure, virtax.NoSuchRecord) and missing.value.failure.kind == "a"


def test_zone_refused_before_sent(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        with pytest.raises(ValueError, match="ttl"):
            client.zone.set("zon_x", name="a.example", kind="a", values=["192.0.2.1"], ttl=timedelta(milliseconds=1500))
        with pytest.raises(ValueError, match="kind"):
            client.zone.set("zon_x", name="a.example", kind="ns", values=["x"])  # type: ignore[arg-type]
        with pytest.raises(TypeError, match="values"):
            client.zone.set("zon_x", name="a.example", kind="a", values="192.0.2.1")


def test_asyncio_zone(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="vk_test") as client:
            made = await client.zone.create("async-zone.example")
            assert (await client.zone.set(made, name="async-zone.example", kind="mx", values=["10 mail"])).records[
                0
            ].kind == "mx"
            assert await client.zone.remove(made.id) == made.id

    asyncio.run(run())
