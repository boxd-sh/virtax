from __future__ import annotations

import asyncio

import virtax


def test_usage_reports(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        reporting = client.usage_reports.get()
        assert reporting == virtax.Reporting(sent=False, because="no-cluster-id", last=None, next=None)


def test_asyncio_usage_reports(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="vk_test") as client:
            assert (await client.usage_reports.get()).because == "no-cluster-id"

    asyncio.run(run())
