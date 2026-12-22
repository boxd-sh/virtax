from __future__ import annotations

import asyncio

import pytest

import virtax


def test_registry_credentials(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        made = client.registry_credential.create(
            "ghcr.io", username="ada", password="hunter2", name="ghcr", labels={"team": "infra"}
        )
        assert made.registry == "ghcr.io" and made.username == "ada" and made.secret is None
        assert made.name == "ghcr" and made.labels == {"team": "infra"} and made.tags == ()
        assert client.registry_credential.get(made) == made
        assert made.id in [one.id for one in client.registry_credential.list(registry="ghcr.io")]
        assert made.id not in [one.id for one in client.registry_credential.list(registry="quay.io")]

        store = client.secret.create_store(secrets={"password": b"hunter3"})
        password = virtax.SecretRef(store=store.id, name="password")
        updated = client.registry_credential.update(made, username="bob", password=password, tags=["ci"])
        assert updated.username == "bob" and updated.secret == password and updated.tags == ("ci",)
        assert client.registry_credential.update(made.id, password="plain").secret is None

        assert client.registry_credential.remove(made) == made.id
        with pytest.raises(virtax.Missing) as gone:
            client.registry_credential.get(made.id)
        assert isinstance(gone.value.failure, virtax.NoSuchCredential)


def test_password_of_no_secret(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        store = client.secret.create_store()
        with pytest.raises(virtax.Missing) as missing:
            client.registry_credential.create(
                "ghcr.io", username="ada", password=virtax.SecretRef(store=store.id, name="nothing")
            )
        assert isinstance(missing.value.failure, virtax.NoSuchSecret)


def test_asyncio_registry(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="vk_test") as client:
            made = await client.registry_credential.create("docker.io", username="ada", password="x")
            assert (await client.registry_credential.get(made.id)).registry == "docker.io"
            assert await client.registry_credential.remove(made.id) == made.id

    asyncio.run(run())
