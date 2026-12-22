"""How both clients reach the API and read its failures, against a control node of the test's own making."""

from __future__ import annotations

import asyncio
import time

import grpc
import pytest

import virtax
from virtax._async import _wire as asyncio_wire
from virtax._proto.virtax.control import disk_pb2
from virtax._proto.virtax.machine import model_pb2
from virtax._sync import _wire as blocking_wire

from .fake import Failing, serving

GET = "virtax.control.disk.Disk/Get"
NO_LEADER = Failing(grpc.StatusCode.UNAVAILABLE, "no control node is leading right now", name="virtax.cluster.NoLeader")


def _disk(id: str = "dsk_1") -> model_pb2.Disk:
    disk = model_pb2.Disk(id=id, size=1 << 30, ready=True)
    disk.made.seconds = 1_798_761_600
    return disk


def test_every_call_carries_the_proof() -> None:
    with serving() as (fake, at), virtax.Client(at, proof="vk_secret") as client:
        fake.answer(GET, _disk())
        client.disk.get("dsk_1")
        assert all(metadata.get("authorization") == "Bearer vk_secret" for _, _, metadata in fake.calls)


def test_a_change_of_leader_is_waited_out() -> None:
    with serving() as (fake, at), virtax.Client(at) as client:
        fake.answer(GET, NO_LEADER, NO_LEADER, _disk())
        started = time.monotonic()
        assert client.disk.get("dsk_1").id == "dsk_1"
        assert time.monotonic() - started >= 0.6
        assert len(fake.called(GET)) == 3


def test_a_leader_not_back_within_ten_seconds_is_the_failure(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(blocking_wire, "LEADER_WAIT", 0.5)
    with serving() as (fake, at), virtax.Client(at) as client:
        fake.answer(GET, NO_LEADER)
        with pytest.raises(virtax.Unavailable) as raised:
            client.disk.get("dsk_1")
        assert isinstance(raised.value.failure, virtax.NoLeader)
        assert str(raised.value) == "no control node is leading right now"


def test_any_other_failure_is_given_at_once_with_its_fields() -> None:
    with serving() as (fake, at), virtax.Client(at) as client:
        fake.answer(GET, Failing(grpc.StatusCode.NOT_FOUND, "no such disk", model_pb2.NoSuchDisk(disk="dsk_9")))
        with pytest.raises(virtax.Missing) as raised:
            client.disk.get("dsk_9")
        assert raised.value.failure == virtax.NoSuchDisk(disk=virtax.DiskId("dsk_9"))
        assert len(fake.called(GET)) == 1
        assert "NoSuchDisk(disk='dsk_9')" in repr(raised.value)


def test_a_failure_is_told_by_its_detail_and_never_by_its_words() -> None:
    with serving() as (fake, at), virtax.Client(at) as client:
        fake.answer(GET, Failing(grpc.StatusCode.NOT_FOUND, "no such disk", name="virtax.machine.NoSuchThingYet"))
        with pytest.raises(virtax.Missing) as raised:
            client.disk.get("dsk_9")
        assert raised.value.failure == virtax.Unrecognized("virtax.machine.NoSuchThingYet", {})


def test_the_asyncio_client_waits_the_leader_out_too() -> None:
    async def run() -> None:
        with serving() as (fake, at):
            async with virtax.AsyncClient(at) as client:
                fake.answer(GET, NO_LEADER, _disk("dsk_2"))
                assert (await client.disk.get("dsk_2")).id == "dsk_2"

    asyncio.run(run())
    assert asyncio_wire.LEADER_WAIT == 10.0


def test_a_number_the_field_cannot_carry_is_refused_before_anything_is_sent() -> None:
    with serving() as (fake, at), virtax.Client(at) as client:
        with pytest.raises(ValueError, match="size"):
            client.disk.create(-1)
        with pytest.raises(TypeError, match="size"):
            client.disk.create(1.5)  # type: ignore[arg-type]
        with pytest.raises(TypeError, match="size"):
            client.disk.create(True)
        with pytest.raises(ValueError, match="size"):
            client.disk.create(1 << 64)
        assert fake.called("virtax.control.disk.Disk/Create") == []


def test_a_size_is_sent_as_it_was_given() -> None:
    with serving() as (fake, at), virtax.Client(at) as client:
        fake.answer("virtax.control.disk.Disk/Create", _disk())
        client.disk.create((1 << 64) - 1)
        (sent,) = fake.called("virtax.control.disk.Disk/Create")
        assert disk_pb2.CreateRequest.FromString(sent).size == (1 << 64) - 1


def test_the_api_and_the_proof_are_read_where_vx_reads_them(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("VIRTAX_API", raising=False)
    with pytest.raises(virtax.Invalid) as raised:
        virtax.Client()
    assert isinstance(raised.value.failure, virtax.NoApi)
    assert "VIRTAX_API" in str(raised.value)
    monkeypatch.setenv("VIRTAX_API", "")
    with pytest.raises(virtax.Invalid):
        virtax.AsyncClient()
    with serving() as (fake, at):
        monkeypatch.setenv("VIRTAX_API", at)
        monkeypatch.setenv("VIRTAX_API_KEY", "vk_from_the_environment")
        fake.answer(GET, _disk())
        with virtax.Client() as client:
            assert client.api == at
            client.disk.get("dsk_1")
        with virtax.Client(proof="vk_given") as client:
            client.disk.get("dsk_1")
        said = [metadata.get("authorization") for name, _, metadata in fake.calls if name == GET]
        assert said == ["Bearer vk_from_the_environment", "Bearer vk_given"]


def test_an_api_after_https_must_be_a_name() -> None:
    for api in ("https://api.example:443", "https://api.example/path", "https://10.0.0.1", "https://"):
        with pytest.raises(virtax.Invalid) as raised:
            virtax.Client(api)
        assert isinstance(raised.value.failure, virtax.NotAnApi)
    assert virtax.Client("https://api.virtax.example").api == "https://api.virtax.example"


def test_a_closed_client_calls_nothing() -> None:
    with serving() as (fake, at):
        client = virtax.Client(at)
        client.close()
        with pytest.raises(virtax.Unavailable) as raised:
            client.disk.get("dsk_1")
        assert isinstance(raised.value.failure, virtax.Closed)
        assert fake.calls == []


def test_nothing_is_called_until_the_first_call() -> None:
    with serving() as (fake, at):
        virtax.Client(at)
        virtax.AsyncClient(at)
        assert fake.calls == []


def test_one_asyncio_client_serves_one_event_loop_after_another() -> None:
    with serving() as (fake, at):
        fake.answer(GET, _disk())
        client = virtax.AsyncClient(at)

        async def get() -> str:
            return (await client.disk.get("dsk_1")).id

        assert asyncio.run(get()) == "dsk_1"
        assert asyncio.run(get()) == "dsk_1"

        async def close() -> None:
            await client.aclose()

        asyncio.run(close())
