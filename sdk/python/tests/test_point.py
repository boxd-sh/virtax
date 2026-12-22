from __future__ import annotations

import asyncio

import virtax


def test_points(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        machine = client.machine.create(client.image.oci("docker.io/library/nginx:1.27"), command=["/bin/sh"])
        taken = client.machine.capture(machine, name="p", labels={"k": "v"})
        ready = client.point.ready(taken)
        assert ready.ready and ready.of == machine.id and ready.shape == machine.shape
        assert ready.needs.architecture == "x86-64"
        got = client.point.get(taken.id)
        assert got.id == taken.id and got.name == "p" and got.labels == {"k": "v"}
        assert [one.id for one in client.point.list(of=machine)] == [taken.id]
        assert [one.id for one in client.point.list(labels={"k": "v"})] == [taken.id]
        assert client.point.update(taken, name="q").name == "q"
        pinned = client.point.pin(taken, on=["worker-1"])
        assert pinned.pinned is not None and pinned.pinned.to == ("worker-1",)
        assert client.point.unpin(taken).pinned is None
        assert client.point.remove(taken) == taken.id
        try:
            client.point.get(taken.id)
        except virtax.Missing as error:
            assert error.failure == virtax.NoSuchPoint(point=taken.id)
        else:
            raise AssertionError("not removed")


def test_asyncio_points(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="vk_test") as client:
            machine = await client.machine.create(await client.image.oci("docker.io/library/nginx:1.27"))
            point = await client.machine.capture(machine, wait=True)
            assert (await client.point.get(point)).ready

    asyncio.run(run())
