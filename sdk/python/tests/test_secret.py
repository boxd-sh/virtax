from __future__ import annotations

import asyncio
from datetime import datetime

import pytest

import virtax


def test_stores_and_secrets(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        store = client.secret.create_store(secrets={"token": b"t0"}, name="ci", labels={"team": "infra"}, tags=["ci"])
        assert store.id.startswith("sto") and store.secrets == ("token",) and store.name == "ci"
        assert store.labels == {"team": "infra"} and store.tags == ("ci",) and isinstance(store.made, datetime)
        assert client.secret.get_store(store) == store
        assert store.id in [one.id for one in client.secret.list_stores(labels={"team": "infra"})]
        assert client.secret.update_store(store, name="deploy").name == "deploy"

        password = virtax.SecretRef(store=store.id, name="password")
        assert client.secret.set(password, b"hunter2").secrets == ("token", "password")
        seen = client.secret.get(password)
        assert seen.store == store.id and seen.name == "password" and seen.set is not None and seen.used_by == ()
        assert [one.name for one in client.secret.list(store)] == ["token", "password"]
        assert client.secret.remove(seen).secrets == ("token",)

        assert sorted(client.secret.set_all(store, {"a": b"1", "b": b"2"}).secrets) == ["a", "b"]
        assert client.secret.remove_store(store) == store.id
        with pytest.raises(virtax.Missing) as gone:
            client.secret.get_store(store.id)
        assert isinstance(gone.value.failure, virtax.NoSuchStore) and gone.value.failure.store == store.id


def test_no_such_secret(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        store = client.secret.create_store()
        with pytest.raises(virtax.Missing) as missing:
            client.secret.get(virtax.SecretRef(store=store.id, name="nothing"))
        assert isinstance(missing.value.failure, virtax.NoSuchSecret)


def test_values_are_bytes(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        with pytest.raises(TypeError, match="secrets\\['token'\\] must be bytes"):
            client.secret.create_store(secrets={"token": "t0"})  # type: ignore[dict-item]
        with pytest.raises(TypeError, match="value must be bytes"):
            client.secret.set(virtax.SecretRef(store="sto_1", name="a"), "x")  # type: ignore[arg-type]


def test_asyncio_secret(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="vk_test") as client:
            store = await client.secret.create_store()
            assert store.secrets == () and store.name is None
            assert await client.secret.list(store) == []
            assert await client.secret.remove_store(store.id) == store.id

    asyncio.run(run())
