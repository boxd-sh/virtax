"""client.inside against the fake of control, which runs a command in /bin/sh on this host and keeps no real guest."""

from __future__ import annotations

import asyncio
from datetime import timedelta

import pytest

import virtax
from virtax._async._wire import AsyncWire
from virtax._async._wire import Method as AsyncMethod
from virtax._proto.virtax.cluster import cluster_pb2
from virtax._proto.virtax.control import machine_pb2
from virtax._proto.virtax.machine import model_pb2
from virtax._sync._wire import Method, Wire
from virtax._sync.inside import Command

CREATE = Method("virtax.control.machine.Machine", "Create", machine_pb2.CreateRequest, cluster_pb2.Placed)


def _request(disk: str) -> machine_pb2.CreateRequest:
    inside = model_pb2.Inside(run=model_pb2.Run(command=["/bin/app"]))
    size = model_pb2.Size(cpus=1, memory=virtax.GiB)
    return machine_pb2.CreateRequest(start=model_pb2.Start(oci=model_pb2.FromOci(disk=disk, size=size, inside=inside)))


def running(client: virtax.Client) -> str:
    """A running oci machine of the fake's, made through the wire: client.machine is another area's."""
    disk = client.disk.create(virtax.GiB, wait=True)
    wire: Wire = client._wire
    return wire.unary(CREATE, _request(disk.id)).id


def ran(command: Command) -> list[virtax.Written]:
    """What COMMAND says, but for what it wrote of nothing: the fake says the errors of every command, if none."""
    return [one for one in command if not isinstance(one, (virtax.Output, virtax.Errors)) or one.bytes]


def test_exec_answers_what_the_command_writes_and_how_it_ended(control: str) -> None:
    with virtax.Client(control) as client:
        machine = running(client)
        with client.inside.exec(machine, ["cat"]) as cat:
            cat.send(virtax.Chunk(bytes=b"hello"))
            cat.end()
            assert ran(cat) == [virtax.Output(bytes=b"hello"), virtax.Exited(code=0)]

        script = "echo out; echo err >&2; echo $A; exit 3"
        command = client.inside.exec(machine, ["sh", "-c", script], env={"A": "x"}, timeout=timedelta(seconds=30))
        command.end()
        said = ran(command)
        assert said == [virtax.Output(bytes=b"out\nx\n"), virtax.Errors(bytes=b"err\n"), virtax.Exited(code=3)]
        match said[-1]:
            case virtax.Exited(code=code):
                assert code == 3
            case other:
                raise AssertionError(other)


def test_exec_ends_at_the_last_thing_said(control: str) -> None:
    with virtax.Client(control) as client:
        machine = running(client)
        command = client.inside.exec(machine, ["true"])
        command.end()
        assert ran(command) == [virtax.Exited(code=0)]
        assert ran(command) == []


def test_a_kept_command_is_there_for_a_join_the_moment_after(control: str) -> None:
    with virtax.Client(control) as client:
        machine = running(client)
        first = client.inside.exec(
            machine, ["sh"], as_="kept", keep=True, terminal=virtax.Terminal(columns=80, rows=24)
        )
        joined = client.inside.join(machine, "kept")
        assert ran(first) == [virtax.Taken()]
        joined.send(virtax.Resize(columns=100, rows=30))
        joined.send(virtax.Chunk(bytes=b"echo hi\n"))
        assert next(joined) == virtax.Output(bytes=b"hi\n")
        joined.send(virtax.Signal(signal="term"))
        assert ran(joined) == [virtax.Signalled(signal="TERM")]


def test_exec_refusals(control: str) -> None:
    with virtax.Client(control) as client:
        machine = running(client)
        held = client.inside.exec(machine, ["sh"], as_="held", keep=True)
        try:
            again = client.inside.exec(machine, ["sh"], as_="held", keep=True)
            ran(again)
        except virtax.Conflict as error:
            assert error.failure == virtax.ExecNameTaken(exec="held")
        else:
            raise AssertionError("not refused")
        held.close()
        try:
            ran(client.inside.join(machine, "nothing"))
        except virtax.Missing as missing:
            assert missing.failure == virtax.NoSuchExec(exec="nothing")
        else:
            raise AssertionError("not refused")
        with pytest.raises(TypeError):
            client.inside.exec(machine, "true")
        with pytest.raises(ValueError):
            client.inside.exec(machine, ["true"], timeout=timedelta(milliseconds=1500))


def test_tunnel_carries_bytes_both_ways(control: str) -> None:
    with virtax.Client(control) as client:
        machine = running(client)
        with client.inside.tunnel(machine, port=8080) as tunnel:
            tunnel.send(virtax.Chunk(bytes=b"ping"))
            assert next(tunnel) == virtax.Chunk(bytes=b"ping")
            tunnel.end()
            assert list(tunnel) == []
        with pytest.raises(TypeError):
            client.inside.tunnel(machine)
        with pytest.raises(TypeError):
            client.inside.tunnel(machine, port=22, socket="/run/s")


def test_call_says_and_answers(control: str) -> None:
    with virtax.Client(control) as client:
        machine = running(client)
        call = client.inside.call(machine, "metrics", "/metrics.Metrics/Read")
        call.send(virtax.Chunk(bytes=b"abc"))
        call.send(virtax.Chunk(bytes=b"de"))
        call.end()
        assert list(call) == [virtax.Chunk(bytes=b"answer to 5 bytes")]


def test_logs(control: str) -> None:
    """The fake starts every stream before it refuses it, so its refusal comes with the first read."""
    with virtax.Client(control) as client:
        machine = running(client)
        lines = list(client.inside.logs(machine))
        assert [one.line for one in lines] == ["starting", "listening on :8080", "ready"]
        assert all(one.stream == "output" and one.at.tzinfo is not None for one in lines)
        assert [one.line for one in client.inside.logs(machine, tail=1, follow=False)] == ["ready"]
        try:
            list(client.inside.logs("mch_nothere"))
        except virtax.Missing as error:
            assert isinstance(error.failure, virtax.NoSuchMachine)
        else:
            raise AssertionError("not refused")


def test_environment_and_set_env(control: str) -> None:
    with virtax.Client(control) as client:
        machine = running(client)
        placed = client.inside.environment(machine, env={"A": "1", "B": "2"})
        assert placed.id == machine
        placed = client.machine.set_env(machine, "C", "3")
        placed = client.machine.set_env(machine, "A", None)
        assert placed.inside is not None
        assert sorted(placed.inside.env) == ["B", "C"]


def test_services_add_and_remove(control: str) -> None:
    with virtax.Client(control) as client:
        machine = running(client)
        uses = virtax.UsesService
        placed = client.inside.services(machine, [uses(service="metrics", config={"every": 5})])
        placed = client.machine.remove_service(machine, "metrics")
        assert placed.inside is not None and list(placed.inside.services) == []
        placed = client.machine.add_service(machine, uses(service="metrics", config=None))
        assert placed.inside is not None and [one.service for one in placed.inside.services] == ["metrics"]
        try:
            client.machine.add_service(machine, uses(service="nothing", config=None))
        except virtax.Missing as error:
            assert error.failure == virtax.NoSuchGuestService(service="nothing")
        else:
            raise AssertionError("not refused")


def test_asyncio_exec_and_join(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control) as client:
            disk = await client.disk.create(virtax.GiB, wait=True)
            wire: AsyncWire = client._wire
            create = AsyncMethod(CREATE.service, CREATE.name, CREATE.request, CREATE.answer)
            machine = (await wire.unary(create, _request(disk.id))).id
            async with await client.inside.exec(machine, ["cat"]) as cat:
                await cat.send(virtax.Chunk(bytes=b"over asyncio"))
                await cat.end()
                said = [one async for one in cat if not isinstance(one, virtax.Errors)]
                assert said == [virtax.Output(bytes=b"over asyncio"), virtax.Exited(code=0)]
            first = await client.inside.exec(machine, ["sh"], as_="a", keep=True)
            joined = await client.inside.join(machine, "a")
            assert [one async for one in first] == [virtax.Taken()]
            await joined.send(virtax.Chunk(bytes=b"exit\n"))
            assert [one async for one in joined] == [virtax.Exited(code=0)]
            lines = [one.line async for one in await client.inside.logs(machine, tail=2)]
            assert lines == ["listening on :8080", "ready"]

    asyncio.run(run())


def test_a_tunnels_answer_ends_where_the_machine_ends_and_what_is_sent_after_still_reaches_it(control: str) -> None:
    """The fake answers as init does with halves: the end of what the caller sends is said back as the end of what it
    answers, and what the caller sends before it is echoed."""
    with virtax.Client(control) as client:
        machine = running(client)
        with client.inside.tunnel(machine, port=8080) as tunnel:
            tunnel.send(virtax.Chunk(bytes=b"first"))
            assert next(tunnel) == virtax.Chunk(bytes=b"first")
            tunnel.send(virtax.Chunk(bytes=b"then"))
            assert next(tunnel) == virtax.Chunk(bytes=b"then")
            tunnel.end()
            assert list(tunnel) == [], "the answer ends at the machine's end, with no empty chunk for it"
