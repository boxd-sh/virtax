from __future__ import annotations

import asyncio

import virtax


def test_blocking_disk(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        made = client.disk.create(virtax.GiB, name="smoke", labels={"a": "b"}, wait=True)
        assert made.ready and made.size == virtax.GiB and made.name == "smoke"
        assert client.disk.get(made).id == made.id
        assert made.id in [one.id for one in client.disk.list(labels={"a": "b"})]
        try:
            client.disk.get("dsk_nothere")
        except virtax.Missing as error:
            match error.failure:
                case virtax.NoSuchDisk(disk=disk):
                    assert disk == "dsk_nothere"
                case other:
                    raise AssertionError(other) from None
        else:
            raise AssertionError("not refused")


def test_asyncio_disk(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="vk_test") as client:
            made = await client.disk.create(virtax.GiB, wait=True)
            assert (await client.disk.get(made.id)).ready

    asyncio.run(run())
