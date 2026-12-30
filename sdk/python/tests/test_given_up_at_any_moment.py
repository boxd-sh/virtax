"""A call given up by its caller at any moment ends as given up, and one given up before it was sent asks nothing of
the cluster (client/client.ts). In the asyncio client a call is given up by cancelling the task that awaits it, and a
task cancelled at once never reaches its wire: nothing is sent. The blocking client's calls cannot be given up by their
caller, only bounded by the API's own deadlines, so the sentence has nothing more to ask of it."""

from __future__ import annotations

import asyncio
import contextlib

import pytest

import virtax

from .fake import serving


def test_asyncio_a_call_cancelled_just_after_it_is_made_asks_nothing_and_ends_cancelled() -> None:
    async def run() -> None:
        with serving() as (fake, at):
            async with virtax.AsyncClient(at) as client:
                # A first call brings the connection up, whatever it is answered.
                with contextlib.suppress(virtax.VirtaxError):
                    await client.machine.get("mch_m1")
                moving = asyncio.ensure_future(client.machine.move("mch_m1"))
                moving.cancel()
                with pytest.raises(asyncio.CancelledError):
                    await moving

                async def follow() -> None:
                    async for _ in await client.inside.logs("mch_m1", follow=True):
                        pass

                following = asyncio.ensure_future(follow())
                following.cancel()
                with pytest.raises(asyncio.CancelledError):
                    await asyncio.wait_for(following, 2)
                await asyncio.sleep(0.2)
            assert fake.called("virtax.control.machine.Machine/Move") == []
            assert fake.called("virtax.control.inside.Inside/Logs") == []

    asyncio.run(run())
