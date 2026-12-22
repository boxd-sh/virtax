from __future__ import annotations

import asyncio

import virtax


def test_range(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        ranges = client.range.list()
        assert {one.name: one.use for one in ranges} == {"public": "ports", "web": "hosts"}
        public = client.range.get("public")
        assert public.blocks == ("198.51.100.0/29",)
        assert public.only == (virtax.PortRange(from_=2000, to=39999), virtax.PortRange(from_=61000, to=65535))
        assert isinstance(public.held[0], virtax.Held)
        assert (public.held[0].address, public.held[0].by) == ("198.51.100.0", "ingress-1")
        assert client.range.get(public) == public
        assert client.range.get("web").only == ()
        try:
            client.range.get("nowhere")
        except virtax.Missing as error:
            assert isinstance(error.failure, virtax.NoSuchRange) and error.failure.range == "nowhere"
        else:
            raise AssertionError("not refused")


def test_asyncio_range(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="vk_test") as client:
            assert [one.name for one in await client.range.list()] == ["public", "web"]
            assert (await client.range.get("web")).use == "hosts"

    asyncio.run(run())
