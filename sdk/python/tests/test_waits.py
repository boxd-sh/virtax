"""The waits on a machine: what was asked waited for until the machine is there, a phase waited for without asking, the
machine followed as it changes, and the events always followed before anything is asked."""

from __future__ import annotations

import asyncio
import threading
import time
from collections.abc import Iterator

import grpc
import pytest

import virtax
from virtax._async import _following as asyncio_following
from virtax._proto.virtax.cluster import cluster_pb2 as cluster_model
from virtax._proto.virtax.machine import machine_pb2 as machine_model
from virtax._sync import _following as blocking_following

from .fake import serving


def _running(client: virtax.Client) -> virtax.Placed:
    arrival = client.machine.create(client.image.oci("docker.io/library/python:3.12-alpine"), wait=True)
    assert isinstance(arrival, virtax.Arrived), arrival
    assert arrival.machine.phase == "running"
    return arrival.machine


def test_a_machine_made_and_waited_for_runs(control: str) -> None:
    with virtax.Client(control) as client:
        machine = _running(client)
        assert client.machine.get(machine).phase == "running"


def test_each_lifecycle_call_waits_until_the_machine_is_there(control: str) -> None:
    with virtax.Client(control) as client:
        machine = _running(client)
        stopped = client.machine.stop(machine, force=True, wait=True)
        assert isinstance(stopped, virtax.Arrived) and stopped.machine.phase == "stopped"
        started = client.machine.start(machine, wait=True)
        assert isinstance(started, virtax.Arrived) and started.machine.phase == "running"
        hibernated = client.machine.hibernate(machine, wait=True)
        assert isinstance(hibernated, virtax.Arrived) and hibernated.machine.phase == "hibernated"
        woken = client.machine.wake(machine, wait=True)
        assert isinstance(woken, virtax.Arrived) and woken.machine.phase == "running"
        paused = client.machine.pause(machine, wait=True)
        assert isinstance(paused, virtax.Arrived) and paused.machine.phase == "paused"
        resumed = client.machine.resume(machine, wait=True)
        assert isinstance(resumed, virtax.Arrived) and resumed.machine.phase == "running"


def test_without_wait_a_lifecycle_call_answers_what_is_wanted(control: str) -> None:
    with virtax.Client(control) as client:
        machine = _running(client)
        wanted = client.machine.stop(machine, force=True)
        assert isinstance(wanted, virtax.Wanted)


def test_until_waits_for_a_phase_another_caller_brings(control: str) -> None:
    with virtax.Client(control) as client, virtax.Client(control) as other:
        machine = _running(client)
        stopping = threading.Timer(0.3, lambda: other.machine.stop(machine, force=True))
        stopping.start()
        try:
            assert client.machine.until(machine, "stopped").phase == "stopped"
        finally:
            stopping.join()


def test_until_a_machine_that_is_removed_is_the_failure_get_gives(control: str) -> None:
    with virtax.Client(control) as client:
        machine = _running(client)
        client.machine.stop(machine, force=True, wait=True)
        threading.Timer(0.3, lambda: client.machine.remove(machine, disks="boot")).start()
        with pytest.raises(virtax.Missing) as raised:
            client.machine.until(machine, "running")
        assert isinstance(raised.value.failure, virtax.NoSuchMachine)


def test_watch_gives_the_machine_now_then_each_change_until_it_is_removed(control: str) -> None:
    with virtax.Client(control) as client:
        machine = _running(client)
        seen: list[str] = []
        with client.machine.watch(machine) as changes:
            for one in changes:
                seen.append(one.phase)
                if one.phase == "running" and len(seen) == 1:
                    client.machine.stop(machine, force=True)
                elif one.phase == "stopped":
                    client.machine.remove(machine, disks="boot")
        assert seen[0] == "running" and "stopped" in seen


def test_the_asyncio_client_waits_too(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control) as client:
            image = await client.image.oci("docker.io/library/python:3.12-alpine")
            arrival = await client.machine.create(image, wait=True)
            assert isinstance(arrival, virtax.Arrived)
            stopped = await client.machine.stop(arrival.machine, force=True, wait=True)
            assert isinstance(stopped, virtax.Arrived) and stopped.machine.phase == "stopped"
            async with await client.machine.watch(arrival.machine) as changes:
                async for one in changes:
                    assert one.phase == "stopped"
                    break
            assert (await client.machine.until(arrival.machine, "stopped")).phase == "stopped"

    asyncio.run(run())


def test_a_wait_whose_events_do_not_start_asks_for_nothing(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(blocking_following, "STARTED_WITHIN", 0.3)
    with serving() as (fake, at), virtax.Client(at) as client:

        def never(request: bytes, context: grpc.ServicerContext) -> list[object]:
            time.sleep(2)
            return []

        fake.answer("virtax.control.cluster.Cluster/Events", never)
        with pytest.raises(virtax.Unavailable) as raised:
            client.machine.start("mch_1", wait=True)
        assert isinstance(raised.value.failure, virtax.TimedOut)
        assert fake.called("virtax.control.machine.Machine/Start") == []
    assert asyncio_following.STARTED_WITHIN == 10.0


def test_the_events_are_followed_before_anything_is_asked() -> None:
    with serving() as (fake, at), virtax.Client(at) as client:
        placed = cluster_model.Placed(id="mch_1", on="worker-1")
        placed.phase = placed.wanted = machine_model.PHASE_RUNNING
        placed.made.seconds = 1_798_761_600
        fake.answer("virtax.control.machine.Machine/Get", placed)
        fake.answer(
            "virtax.control.machine.Machine/Start",
            cluster_model.Wanted(machine="mch_1", wanted=machine_model.PHASE_RUNNING),
        )
        arrival = client.machine.start("mch_1", wait=True)
        assert isinstance(arrival, virtax.Arrived)
        order = [name for name, _, _ in fake.calls if not name.endswith("/Nodes")]
        assert order[:3] == [
            "virtax.control.cluster.Cluster/Events",
            "virtax.control.machine.Machine/Start",
            "virtax.control.machine.Machine/Get",
        ]


def _placed(**fields: object) -> cluster_model.Placed:
    placed = cluster_model.Placed(id="mch_1", **fields)  # type: ignore[arg-type]
    placed.phase = placed.wanted = machine_model.PHASE_RUNNING
    placed.made.seconds = 1_798_761_600
    return placed


def test_a_move_has_got_there_once_it_is_on_its_destination_and_no_longer_arriving() -> None:
    from virtax._proto.virtax.control import cluster_pb2

    with serving() as (fake, at), virtax.Client(at) as client:
        arriving = _placed(on="worker-2")
        arriving.arriving.MergeFrom(cluster_model.Arriving(**{"from": "worker-1"}))
        fake.answer("virtax.control.machine.Machine/Move", _placed(on="worker-1", moving="worker-2"))
        fake.answer("virtax.control.machine.Machine/Get", arriving, _placed(on="worker-2"))

        def changed(request: bytes, context: grpc.ServicerContext) -> list[object]:
            time.sleep(0.2)
            event = cluster_pb2.Event(at=1)
            event.changed.id = "mch_1"
            return [event]

        fake.answer("virtax.control.cluster.Cluster/Events", changed)
        arrival = client.machine.move("mch_1", to="worker-2", wait=True)
        assert isinstance(arrival, virtax.Arrived) and arrival.machine.on == "worker-2"


def test_a_move_called_off_ends_with_the_workers_words_once_it_is_known_to_be_this_ones() -> None:
    from virtax._proto.virtax.control import cluster_pb2

    with serving() as (fake, at), virtax.Client(at) as client:
        off = _placed(on="worker-1")
        off.called_off.doing = cluster_model.DOING_MOVE
        off.called_off.why = "worker-2 did not take the machine in time"
        fake.answer("virtax.control.machine.Machine/Move", _placed(on="worker-1", moving="worker-2"))
        fake.answer("virtax.control.machine.Machine/Get", off)

        def called_off(request: bytes, context: grpc.ServicerContext) -> list[object]:
            time.sleep(0.2)
            event = cluster_pb2.Event(at=1)
            event.machine_called_off.machine = "mch_1"
            return [event]

        fake.answer("virtax.control.cluster.Cluster/Events", called_off)
        arrival = client.machine.move("mch_1", to="worker-2", wait=True)
        assert isinstance(arrival, virtax.CalledOff)
        assert arrival.doing == "move" and arrival.why == "worker-2 did not take the machine in time"


def test_a_call_off_told_after_another_event_of_its_change_ends_the_wait_though_the_events_broke_between_them() -> None:
    """Several events can share one position, the events of one change: events that break between two of them are
    followed again from the position before, so the second still comes, here the call-off's, the only thing that tells
    a call-off the node behind the move still shows is this move's."""
    from virtax._proto.virtax.control import cluster_pb2

    from .fake import Failing

    with serving() as (fake, at), virtax.Client(at) as client:
        off = _placed(on="worker-1")
        off.called_off.doing = cluster_model.DOING_MOVE
        off.called_off.why = "worker-2 did not take the machine in time"
        fake.answer("virtax.control.machine.Machine/Move", _placed(on="worker-1", moving="worker-2"))
        fake.answer("virtax.control.machine.Machine/Get", off)
        ready = cluster_pb2.Event(at=7)
        ready.disk_ready.disk = "dsk_1"
        called_off = cluster_pb2.Event(at=7)
        called_off.machine_called_off.machine = "mch_1"
        asked: list[int | None] = []

        def logged(request: bytes, context: grpc.ServicerContext) -> Iterator[object]:
            given = cluster_pb2.EventsRequest.FromString(request)
            after = given.after if given.HasField("after") else None
            asked.append(after)
            time.sleep(0.2)
            for event in (ready, called_off):
                if after is not None and after != 0 and event.at <= after:
                    continue
                yield event
                if len(asked) == 1:
                    yield Failing(grpc.StatusCode.UNAVAILABLE, "the connection broke")
            time.sleep(10)

        fake.answer("virtax.control.cluster.Cluster/Events", logged)
        ended: list[object] = []
        waiting = threading.Thread(
            target=lambda: ended.append(client.machine.move("mch_1", to="worker-2", wait=True)), daemon=True
        )
        waiting.start()
        waiting.join(5)
        assert ended, "the wait ends: the call-off's event came though the events broke before it"
        arrival = ended[0]
        assert isinstance(arrival, virtax.CalledOff), arrival
        assert arrival.doing == "move" and arrival.why == "worker-2 did not take the machine in time"
        assert asked[:2] == [None, 6]


def _stopped_then_running() -> tuple[cluster_model.Placed, cluster_model.Placed]:
    stopped = _placed(on="worker-1")
    stopped.phase = machine_model.PHASE_STOPPED
    return stopped, _placed(on="worker-1")


def test_a_wait_reads_the_machine_every_three_seconds_beside_its_events() -> None:
    with serving() as (fake, at), virtax.Client(at) as client:

        def quiet(request: bytes, context: grpc.ServicerContext) -> list[object]:
            context.send_initial_metadata(())
            time.sleep(8)
            return []

        fake.answer("virtax.control.cluster.Cluster/Events", quiet)
        fake.answer(
            "virtax.control.machine.Machine/Start",
            cluster_model.Wanted(machine="mch_1", wanted=machine_model.PHASE_RUNNING),
        )
        fake.answer("virtax.control.machine.Machine/Get", *_stopped_then_running())
        started = time.monotonic()
        arrival = client.machine.start("mch_1", wait=True)
        took = time.monotonic() - started
        assert isinstance(arrival, virtax.Arrived) and arrival.machine.phase == "running"
        assert 2.5 < took < 6, took


def test_a_wait_whose_events_cannot_be_followed_again_goes_on_by_reading() -> None:
    from .fake import Failing

    with serving() as (fake, at), virtax.Client(at) as client:

        def ended(request: bytes, context: grpc.ServicerContext) -> list[object]:
            context.send_initial_metadata(())
            return []

        refused = Failing(grpc.StatusCode.FAILED_PRECONDITION, "not now", name="virtax.machine.NotNow")
        fake.answer("virtax.control.cluster.Cluster/Events", ended, refused)
        fake.answer(
            "virtax.control.machine.Machine/Start",
            cluster_model.Wanted(machine="mch_1", wanted=machine_model.PHASE_RUNNING),
        )
        stopped, running = _stopped_then_running()
        fake.answer("virtax.control.machine.Machine/Get", stopped, stopped, running)
        arrival = client.machine.start("mch_1", wait=True)
        assert isinstance(arrival, virtax.Arrived) and arrival.machine.phase == "running"
        assert len(fake.called("virtax.control.cluster.Cluster/Events")) >= 2
