"""The secrets of the cluster: client.secret."""

from __future__ import annotations

import builtins
from collections.abc import Mapping, Sequence

from virtax import _given
from virtax._common import describe, matching, ref
from virtax._convert import decode
from virtax._ids import StoreId
from virtax._proto.virtax.control import secret_pb2
from virtax._proto.virtax.machine import model_pb2
from virtax._types.secret import Secret, SecretRef, SecretStore

from ._wire import AsyncWire, Method

_SECRET = "virtax.control.secret.Secret"
CREATE_STORE = Method(_SECRET, "CreateStore", secret_pb2.CreateStoreRequest, model_pb2.SecretStore)
GET_STORE = Method(_SECRET, "GetStore", secret_pb2.GetStoreRequest, model_pb2.SecretStore)
LIST_STORES = Method(_SECRET, "ListStores", secret_pb2.ListStoresRequest, secret_pb2.ListStoresAnswer)
UPDATE_STORE = Method(_SECRET, "UpdateStore", secret_pb2.UpdateStoreRequest, model_pb2.SecretStore)
SET = Method(_SECRET, "Set", secret_pb2.SetRequest, model_pb2.SecretStore)
SET_ALL = Method(_SECRET, "SetAll", secret_pb2.SetAllRequest, model_pb2.SecretStore)
REMOVE = Method(_SECRET, "Remove", secret_pb2.RemoveRequest, model_pb2.SecretStore)
REMOVE_STORE = Method(_SECRET, "RemoveStore", secret_pb2.RemoveStoreRequest, secret_pb2.RemoveStoreAnswer)
GET = Method(_SECRET, "Get", secret_pb2.GetRequest, secret_pb2.SecretSeen)
LIST = Method(_SECRET, "List", secret_pb2.ListRequest, secret_pb2.ListAnswer)

StoreRef = SecretStore | str
"""A store, as the SDK gave it or by its id."""


def _secret(message: model_pb2.SecretRef, secret: SecretRef | Secret) -> None:
    if not isinstance(secret, (SecretRef, Secret)):
        raise TypeError(f"secret must be a virtax.SecretRef or a virtax.Secret, not {secret!r}")
    message.store = _given.text("secret.store", secret.store)
    message.name = _given.text("secret.name", secret.name)


def _bytes(field: str, value: object) -> bytes:
    if not isinstance(value, (bytes, bytearray, memoryview)):
        raise TypeError(f"{field} must be bytes, not {value!r}")
    return bytes(value)


def _values(field: str, secrets: Mapping[str, bytes]) -> dict[str, bytes]:
    if not isinstance(secrets, Mapping):
        raise TypeError(f"{field} must be a mapping of str to bytes, not {secrets!r}")
    return {_given.text(f"{field} key", name): _bytes(f"{field}[{name!r}]", value) for name, value in secrets.items()}


class AsyncSecrets:
    """The secrets of the cluster, in stores."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def create_store(
        self,
        *,
        secrets: Mapping[str, bytes] | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> SecretStore:
        """Proposes a new store, with its secrets in the same step when they are given."""
        request = secret_pb2.CreateStoreRequest()
        if secrets is not None:
            request.secrets.update(_values("secrets", secrets))
        describe(request.described, name, labels, tags)
        return decode(SecretStore, await self._wire.unary(CREATE_STORE, request))

    async def get_store(self, store: StoreRef) -> SecretStore:
        """One store and the names in it, as this node's repository has it."""
        request = secret_pb2.GetStoreRequest(store=ref(store, "store"))
        return decode(SecretStore, await self._wire.unary(GET_STORE, request))

    async def list_stores(
        self,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> builtins.list[SecretStore]:
        """Every store; fewer when the request narrows the list to those of this very name, every one of these labels
        and every one of these tags."""
        request = secret_pb2.ListStoresRequest()
        matching(request.matching, name, labels, tags)
        answer = await self._wire.unary(LIST_STORES, request)
        return [decode(SecretStore, one) for one in answer.stores]

    async def update_store(
        self,
        store: StoreRef,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> SecretStore:
        """Proposes that the store's name, labels or tags are each as given; what is not given stays as it is."""
        request = secret_pb2.UpdateStoreRequest(store=ref(store, "store"))
        describe(request.described, name, labels, tags)
        return decode(SecretStore, await self._wire.unary(UPDATE_STORE, request))

    async def set(self, secret: SecretRef | Secret, value: bytes) -> SecretStore:
        """Proposes that the secret has VALUE, made or replaced; what refers to it uses the new value from then on."""
        request = secret_pb2.SetRequest()
        _secret(request.secret, secret)
        request.value = _bytes("value", value)
        return decode(SecretStore, await self._wire.unary(SET, request))

    async def set_all(self, store: StoreRef, secrets: Mapping[str, bytes]) -> SecretStore:
        """Proposes that the store holds exactly SECRETS: a name not among them goes, which is refused while something
        refers to it. At least one: no secrets at all cannot be told from secrets left out, so it is refused as not
        given; a store is emptied with `remove`, secret by secret, or with `remove_store`."""
        request = secret_pb2.SetAllRequest(store=ref(store, "store"))
        request.secrets.update(_values("secrets", secrets))
        return decode(SecretStore, await self._wire.unary(SET_ALL, request))

    async def remove(self, secret: SecretRef | Secret) -> SecretStore:
        """Proposes that a secret nothing refers to is gone."""
        request = secret_pb2.RemoveRequest()
        _secret(request.secret, secret)
        return decode(SecretStore, await self._wire.unary(REMOVE, request))

    async def remove_store(self, store: StoreRef) -> StoreId:
        """Proposes that a store none of whose secrets anything refers to is gone. Answers the id of the store
        removed."""
        answer = await self._wire.unary(REMOVE_STORE, secret_pb2.RemoveStoreRequest(store=ref(store, "store")))
        return StoreId(answer.removed)

    async def get(self, secret: SecretRef | Secret) -> Secret:
        """What the cluster says of one secret, as this node's repository has it: when it was set and what refers to
        it, never its value."""
        request = secret_pb2.GetRequest()
        _secret(request.secret, secret)
        return decode(Secret, await self._wire.unary(GET, request))

    async def list(self, store: StoreRef) -> builtins.list[Secret]:
        """The same of every secret in one store, in the order of their names."""
        answer = await self._wire.unary(LIST, secret_pb2.ListRequest(store=ref(store, "store")))
        return [decode(Secret, one) for one in answer.secrets]
