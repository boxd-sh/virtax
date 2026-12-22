"""Who calls, and how: client.access."""

from __future__ import annotations

import builtins
from collections.abc import Mapping, Sequence
from datetime import datetime

from virtax import _given
from virtax._common import describe, matching, ref
from virtax._convert import decode, given
from virtax._ids import KeyId, PersonId
from virtax._proto.virtax.cluster import access_pb2 as model_pb2
from virtax._proto.virtax.control import access_pb2
from virtax._types.access import (
    ApiKey,
    BeginAnswer,
    CreateKeyAnswer,
    MeAnswer,
    PairAnswer,
    PairingAnswer,
    Session,
    read_me,
)

from ._wire import AsyncWire, Method

_ACCESS = "virtax.control.access.Access"
PROVIDER = Method(_ACCESS, "Provider", access_pb2.ProviderRequest, access_pb2.ProviderAnswer)
BEGIN = Method(_ACCESS, "Begin", access_pb2.BeginRequest, access_pb2.BeginAnswer)
FINISH = Method(_ACCESS, "Finish", access_pb2.FinishRequest, access_pb2.Session)
PAIR = Method(_ACCESS, "Pair", access_pb2.PairRequest, access_pb2.PairAnswer)
PAIRING = Method(_ACCESS, "Pairing", access_pb2.PairingRequest, access_pb2.PairingAnswer)
APPROVE = Method(_ACCESS, "Approve", access_pb2.ApproveRequest, access_pb2.ApproveAnswer)
PAIRED = Method(_ACCESS, "Paired", access_pb2.PairedRequest, access_pb2.Session)
ME = Method(_ACCESS, "Me", access_pb2.MeRequest, access_pb2.MeAnswer)
SIGN_OUT = Method(_ACCESS, "SignOut", access_pb2.SignOutRequest, access_pb2.SignOutAnswer)
CREATE_KEY = Method(_ACCESS, "CreateKey", access_pb2.CreateKeyRequest, access_pb2.CreateKeyAnswer)
GET_KEY = Method(_ACCESS, "GetKey", access_pb2.GetKeyRequest, model_pb2.ApiKey)
LIST_KEYS = Method(_ACCESS, "ListKeys", access_pb2.ListKeysRequest, access_pb2.ListKeysAnswer)
UPDATE_KEY = Method(_ACCESS, "UpdateKey", access_pb2.UpdateKeyRequest, model_pb2.ApiKey)
REVOKE_KEY = Method(_ACCESS, "RevokeKey", access_pb2.RevokeKeyRequest, access_pb2.RevokeKeyAnswer)

KeyRef = ApiKey | str
"""An API key, as the SDK gave it or by its id."""


class AsyncAccess:
    """Who calls, and how: signing in, sessions and API keys."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def provider(self) -> str:
        """The provider people sign in with, so that a page can say before anyone tries that nobody can: its
        issuer."""
        return (await self._wire.unary(PROVIDER, access_pb2.ProviderRequest())).issuer

    async def begin(self) -> BeginAnswer:
        """Starts a sign-in for a person at a browser: answers where the browser goes to sign in with the provider.
        The provider sends it back to the console afterwards, with its answer."""
        return decode(BeginAnswer, await self._wire.unary(BEGIN, access_pb2.BeginRequest()))

    async def finish(self, attempt: BeginAnswer | str, answer: str) -> Session:
        """A new session of the person the provider vouches for in ANSWER, the address the provider sent the browser
        back to, whole; a sign-in is finished once."""
        request = access_pb2.FinishRequest(
            attempt=attempt.attempt if isinstance(attempt, BeginAnswer) else _given.text("attempt", attempt),
            answer=_given.text("answer", answer),
        )
        return decode(Session, await self._wire.unary(FINISH, request))

    async def pair(self, *, what: str | None = None) -> PairAnswer:
        """Starts signing in a program that has no browser of its own, such as the command line on a remote computer:
        the program shows its person the code and where the console is, and waits to be approved (`paired`).

        `what` is what is asking, such as vx on the computer build-7, for the person to read before they approve."""
        request = access_pb2.PairRequest()
        if what is not None:
            request.what = _given.text("what", what)
        return decode(PairAnswer, await self._wire.unary(PAIR, request))

    async def pairing(self, code: str) -> PairingAnswer:
        """What is waiting with CODE, and since when, for a person who is signed in to read before they approve
        it."""
        request = access_pb2.PairingRequest(code=_given.text("code", code))
        return decode(PairingAnswer, await self._wire.unary(PAIRING, request))

    async def approve(self, code: str) -> PersonId:
        """A person who is signed in says that the program showing CODE is theirs. Answers the person who
        approved."""
        answer = await self._wire.unary(APPROVE, access_pb2.ApproveRequest(code=_given.text("code", code)))
        return PersonId(answer.approved)

    async def paired(self, pairing: PairAnswer | str) -> Session:
        """Answers when the pairing has been approved, with a new session of the person who approved it; it answers
        once. However long that takes, it is one call."""
        request = access_pb2.PairedRequest(
            pairing=pairing.pairing if isinstance(pairing, PairAnswer) else _given.text("pairing", pairing)
        )
        return decode(Session, await self._wire.unary(PAIRED, request))

    async def me(self) -> MeAnswer:
        """Who is calling, and what proved it."""
        return read_me(await self._wire.unary(ME, access_pb2.MeRequest()))

    async def sign_out(self) -> PersonId:
        """Proposes that the session this call carries has ended. Answers the person signed out."""
        return PersonId((await self._wire.unary(SIGN_OUT, access_pb2.SignOutRequest())).signed_out)

    async def create_key(
        self,
        *,
        expires: datetime | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> CreateKeyAnswer:
        """Proposes a new API key of the person calling, and answers its secret this once. A key cannot make a key.
        `expires` is when the key stops working by itself; never, when not given."""
        request = access_pb2.CreateKeyRequest()
        given(request, "expires", "expires", datetime, expires)
        describe(request.described, name, labels, tags)
        return decode(CreateKeyAnswer, await self._wire.unary(CREATE_KEY, request))

    async def get_key(self, key: KeyRef) -> ApiKey:
        """One of the caller's own API keys."""
        return decode(ApiKey, await self._wire.unary(GET_KEY, access_pb2.GetKeyRequest(key=ref(key, "key"))))

    async def list_keys(
        self,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> builtins.list[ApiKey]:
        """The API keys of the person calling; fewer when the request narrows the list to those of this very name,
        every one of these labels and every one of these tags."""
        request = access_pb2.ListKeysRequest()
        matching(request.matching, name, labels, tags)
        answer = await self._wire.unary(LIST_KEYS, request)
        return [decode(ApiKey, one) for one in answer.keys]

    async def update_key(
        self,
        key: KeyRef,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> ApiKey:
        """Proposes that the key's name, labels or tags are each as given; what is not given stays as it is."""
        request = access_pb2.UpdateKeyRequest(key=ref(key, "key"))
        describe(request.described, name, labels, tags)
        return decode(ApiKey, await self._wire.unary(UPDATE_KEY, request))

    async def revoke_key(self, key: KeyRef) -> KeyId:
        """Proposes that the key has stopped working, from this moment on. Answers the id of the key revoked."""
        answer = await self._wire.unary(REVOKE_KEY, access_pb2.RevokeKeyRequest(key=ref(key, "key")))
        return KeyId(answer.revoked)
