from __future__ import annotations

import asyncio

import virtax


def test_images(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        oci = client.image.oci("docker.io/library/nginx:1.27", architecture="x86-64", name="nginx")
        disk = client.disk.get(oci.disk)
        assert disk.ready and disk.name == "nginx" and disk.architecture == "x86-64"
        assert oci.says == disk.says

        efi = client.image.efi("https://example.com/os.raw", name="os")
        assert client.disk.get(efi.disk).ready

        machine = client.machine.create(oci)
        point = client.machine.capture(machine)
        carried = client.image.point(point)
        assert carried.point == point.id
        copy = client.disk.get(carried.disk)
        assert copy.ready and copy.id not in [one.disk for one in point.disks]
        again = client.machine.create(carried)
        assert again.shape.kind == "oci"

        own = client.disk.create(virtax.GiB, wait=True)
        assert client.image.point(point.id, disk=own) == virtax.FromPoint(point=point.id, disk=own.id)


def test_asyncio_images(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="vk_test") as client:
            oci = await client.image.oci("docker.io/library/nginx:1.27")
            assert (await client.disk.get(oci.disk)).ready

    asyncio.run(run())
