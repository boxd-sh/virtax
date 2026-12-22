from __future__ import annotations

import asyncio
from datetime import datetime, timedelta, timezone

import pytest

import virtax


def test_sign_in(control: str) -> None:
    with virtax.Client(control) as client:
        assert client.access.provider() == "https://accounts.virtax.example"
        begun = client.access.begin()
        assert begun.attempt.startswith("att") and begun.at.endswith(begun.attempt)
        with pytest.raises(virtax.Invalid) as refused:
            client.access.finish(begun, "https://console.virtax.example/back?error=denied")
        assert isinstance(refused.value.failure, virtax.Refused)
        begun = client.access.begin()
        session = client.access.finish(begun.attempt, "https://console.virtax.example/back?code=1")
        assert session.token == "session-token" and session.person.email == "ada@example.com"
        assert session.person.name == "Ada" and session.until > datetime.now(timezone.utc)
        with pytest.raises(virtax.Missing) as missing:
            client.access.finish(begun, "https://console.virtax.example/back?code=1")
        assert isinstance(missing.value.failure, virtax.NoSuchAttempt)


def test_pairing(control: str) -> None:
    with virtax.Client(control, proof="session-token") as client:
        pair = client.access.pair(what="vx on build-7")
        assert pair.code == "ABCD-EFGH" and pair.pairing == "pairing-1"
        waiting = client.access.pairing(pair.code)
        assert waiting.what == "vx on build-7" and isinstance(waiting.since, datetime)
        with pytest.raises(virtax.Missing) as missing:
            client.access.pairing("ZZZZ-ZZZZ")
        assert isinstance(missing.value.failure, virtax.NoSuchPairing)
        assert client.access.approve(pair.code) == "person-1"
        assert client.access.paired(pair).person.id == "person-1"
        assert client.access.paired("pairing-1").token == "session-token"
    with virtax.Client(control, proof="vk_test") as client, pytest.raises(virtax.Forbidden) as refused:
        client.access.pairing("ABCD-EFGH")
    assert isinstance(refused.value.failure, virtax.NeedsPerson)


def test_me_and_sign_out(control: str) -> None:
    with virtax.Client(control, proof="session-token") as client:
        me = client.access.me()
        assert me.person.id == "person-1" and me.with_ == "session"
        assert client.access.sign_out() == "person-1"
    with virtax.Client(control, proof="vk_test") as client:
        assert client.access.me().with_ == "key_ofprogram"


def test_keys(control: str) -> None:
    expires = datetime.now(timezone.utc).replace(microsecond=0) + timedelta(days=7)
    with virtax.Client(control, proof="session-token") as client:
        made = client.access.create_key(expires=expires, name="ci", labels={"team": "infra"}, tags=["ci"])
        assert made.secret.startswith("vx_") and made.key.of == "person-1"
        key = made.key
        assert key.name == "ci" and key.labels == {"team": "infra"} and key.tags == ("ci",)
        assert key.expires == expires and key.used is None
        assert client.access.get_key(key) == key
        assert key.id in [one.id for one in client.access.list_keys(labels={"team": "infra"})]
        assert client.access.list_keys(name="nothing-has-this-name") == []
        updated = client.access.update_key(key, name="deploy")
        assert updated.name == "deploy" and updated.labels == {"team": "infra"}
        assert client.access.revoke_key(key.id) == key.id
        with pytest.raises(virtax.Missing) as missing:
            client.access.get_key(key)
        assert isinstance(missing.value.failure, virtax.NoSuchKey) and missing.value.failure.key == key.id
    with virtax.Client(control, proof="vk_test") as client, pytest.raises(virtax.Forbidden) as refused:
        client.access.create_key()
    assert isinstance(refused.value.failure, virtax.NeedsPerson)


def test_asyncio_access(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="session-token") as client:
            assert (await client.access.me()).with_ == "session"
            made = await client.access.create_key()
            assert made.key.expires is None and made.key.name is None
            assert (await client.access.revoke_key(made.key)) == made.key.id

    asyncio.run(run())
