"""The issuers of certificates the configuration names: client.issuer."""

from __future__ import annotations

import builtins

from virtax import _given
from virtax._proto.virtax.control import issuer_pb2
from virtax._types.issuer import IssuerAnswer, IssuersAnswer, IssuerSeen, seen

from ._wire import AsyncWire, Method

_ISSUER = "virtax.control.issuer.Issuer"
GET = Method(_ISSUER, "Get", issuer_pb2.GetRequest, issuer_pb2.GetAnswer)
LIST = Method(_ISSUER, "List", issuer_pb2.ListRequest, issuer_pb2.ListAnswer)


class AsyncIssuers:
    """The issuers of certificates the configuration names. They are configuration, not something a caller makes: the
    control API only reads them, and never gives a key back."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def get(self, issuer: IssuerSeen | str) -> IssuerAnswer:
        """One issuer, as the configuration has it, without its keys, and whether hosts get this issuer when they name
        none."""
        name = _given.text("issuer", issuer if isinstance(issuer, str) else issuer.name)
        answer = await self._wire.unary(GET, issuer_pb2.GetRequest(issuer=name))
        return IssuerAnswer(issuer=seen(answer.issuer), default=answer.default)

    async def list(self) -> IssuersAnswer:
        """Every issuer in the configuration, without their keys, and which one hosts get when they name none."""
        answer = await self._wire.unary(LIST, issuer_pb2.ListRequest())
        issuers: builtins.list[IssuerSeen] = [seen(one) for one in answer.issuers]
        return IssuersAnswer(issuers=tuple(issuers), default=answer.default if answer.HasField("default") else None)
