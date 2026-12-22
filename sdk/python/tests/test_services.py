"""client.host_service and client.guest_service against the fake of control's configuration."""

from __future__ import annotations

import asyncio

import virtax


def test_host_service(control: str) -> None:
    with virtax.Client(control) as client:
        metadata = client.host_service.get("metadata")
        assert metadata == virtax.HostService(
            name=virtax.ServiceName("metadata"),
            at=virtax.MachineAddress("169.254.169.254"),
            image=virtax.ImageName("registry.virtax.example/metadata:1"),
            command=(),
            args=(),
            config={"region": "eu"},
            variables={"MODE": "strict"},
        )
        assert client.host_service.list() == []
        try:
            client.host_service.get("nothing")
        except virtax.Missing as error:
            assert error.failure == virtax.NoSuchHostService(service="nothing")
        else:
            raise AssertionError("not refused")


def test_guest_service(control: str) -> None:
    with virtax.Client(control) as client:
        metrics = client.guest_service.get("metrics")
        assert metrics.hooks == ("before-capture", "after-start-from-point")
        assert (metrics.command, metrics.keeps) == (("/metrics",), "/var/lib/metrics")
        assert [(one.name, one.hooks, one.keeps) for one in client.guest_service.list()] == [("metrics", (), None)]
        try:
            client.guest_service.get("nothing")
        except virtax.Missing as error:
            assert error.failure == virtax.NoSuchGuestService(service="nothing")
        else:
            raise AssertionError("not refused")


def test_asyncio_services(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control) as client:
            assert (await client.host_service.get("metadata")).config == {"region": "eu"}
            assert (await client.host_service.list()) == []
            assert (await client.guest_service.get("metrics")).image == "registry.virtax.example/metrics:1"
            assert len(await client.guest_service.list()) == 1

    asyncio.run(run())
