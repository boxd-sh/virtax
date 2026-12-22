"""The ranges of outside addresses the cluster's configuration gives: client.range."""

from __future__ import annotations

import builtins

from virtax import _given
from virtax._convert import decode
from virtax._proto.virtax.cluster import ingress_pb2
from virtax._proto.virtax.control import range_pb2
from virtax._types.range import Range

from ._wire import AsyncWire, Method

_RANGE = "virtax.control.range.Range"
GET = Method(_RANGE, "Get", range_pb2.GetRequest, ingress_pb2.Range)
LIST = Method(_RANGE, "List", range_pb2.ListRequest, range_pb2.ListAnswer)

RangeRef = Range | str
"""A range, as the SDK gave it or by its name."""


def range_name(range: RangeRef, field: str) -> str:
    """The name of RANGE, given as its name or as the range itself."""
    return _given.text(field, range if isinstance(range, str) else range.name)


class AsyncRanges:
    """The ranges of outside addresses the cluster's configuration gives. They are configuration, not something a
    caller makes: the control API only reads them."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def get(self, range: RangeRef) -> Range:
        """One range, as the configuration has it and this node's repository knows who holds its addresses."""
        request = range_pb2.GetRequest(range=range_name(range, "range"))
        return decode(Range, await self._wire.unary(GET, request))

    async def list(self) -> builtins.list[Range]:
        """Every range."""
        answer = await self._wire.unary(LIST, range_pb2.ListRequest())
        return [decode(Range, one) for one in answer.ranges]
