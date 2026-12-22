"""The credentials the cluster signs in to registries with: client.registry_credential."""

from __future__ import annotations

import builtins
from collections.abc import Mapping, Sequence

from virtax import _given
from virtax._common import describe, matching, ref
from virtax._convert import decode
from virtax._ids import CredentialId
from virtax._proto.virtax.control import registry_pb2
from virtax._proto.virtax.machine import model_pb2
from virtax._types.registry import RegistryCredential
from virtax._types.secret import SecretRef

from ._wire import AsyncWire, Method

_REGISTRY = "virtax.control.registry.RegistryCredential"
CREATE = Method(_REGISTRY, "Create", registry_pb2.CreateRequest, model_pb2.RegistryCredential)
GET = Method(_REGISTRY, "Get", registry_pb2.GetRequest, model_pb2.RegistryCredential)
LIST = Method(_REGISTRY, "List", registry_pb2.ListRequest, registry_pb2.ListAnswer)
UPDATE = Method(_REGISTRY, "Update", registry_pb2.UpdateRequest, model_pb2.RegistryCredential)
REMOVE = Method(_REGISTRY, "Remove", registry_pb2.RemoveRequest, registry_pb2.RemoveAnswer)

CredentialRef = RegistryCredential | str
"""A registry credential, as the SDK gave it or by its id."""


def _password(request: registry_pb2.CreateRequest | registry_pb2.UpdateRequest, password: str | SecretRef) -> None:
    if isinstance(password, SecretRef):
        request.secret.store = _given.text("password.store", password.store)
        request.secret.name = _given.text("password.name", password.name)
    else:
        request.text = _given.text("password", password)


class AsyncRegistryCredentials:
    """The credentials the cluster signs in to registries with."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def create(
        self,
        registry: str,
        *,
        username: str,
        password: str | SecretRef,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> RegistryCredential:
        """Proposes a new credential for REGISTRY, such as ghcr.io. A password given as words is kept with the
        credential. One given as a secret is read from that secret each time an image is fetched, so setting the
        secret anew changes the password, and the secret is not removed while the credential refers to it."""
        request = registry_pb2.CreateRequest(
            registry=_given.text("registry", registry), username=_given.text("username", username)
        )
        _password(request, password)
        describe(request.described, name, labels, tags)
        return decode(RegistryCredential, await self._wire.unary(CREATE, request))

    async def get(self, credential: CredentialRef) -> RegistryCredential:
        """One credential, without its password, as this node's repository has it."""
        request = registry_pb2.GetRequest(credential=ref(credential, "credential"))
        return decode(RegistryCredential, await self._wire.unary(GET, request))

    async def list(
        self,
        *,
        registry: str | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> builtins.list[RegistryCredential]:
        """Every credential, without passwords; fewer when the request names a registry, or narrows the list to those
        of this very name, every one of these labels and every one of these tags."""
        request = registry_pb2.ListRequest()
        if registry is not None:
            request.registry = _given.text("registry", registry)
        matching(request.matching, name, labels, tags)
        answer = await self._wire.unary(LIST, request)
        return [decode(RegistryCredential, one) for one in answer.credentials]

    async def update(
        self,
        credential: CredentialRef,
        *,
        username: str | None = None,
        password: str | SecretRef | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> RegistryCredential:
        """Proposes that the credential's name, labels or tags are as given, and that it signs in with the user name
        and the password given, each staying as it was when it is not given. Its registry never changes."""
        request = registry_pb2.UpdateRequest(credential=ref(credential, "credential"))
        if username is not None:
            request.username = _given.text("username", username)
        if password is not None:
            _password(request, password)
        describe(request.described, name, labels, tags)
        return decode(RegistryCredential, await self._wire.unary(UPDATE, request))

    async def remove(self, credential: CredentialRef) -> CredentialId:
        """Proposes that the credential is gone. Nothing refers to a credential once an image has been fetched with
        it, so this is never refused. Answers the id of the credential removed."""
        answer = await self._wire.unary(REMOVE, registry_pb2.RemoveRequest(credential=ref(credential, "credential")))
        return CredentialId(answer.removed)
