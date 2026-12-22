"""The usage reports the cluster sends: client.usage_reports."""

from __future__ import annotations

from virtax._proto.virtax.control import usage_reports_pb2
from virtax._types.usage_reports import Reporting, read_reporting

from ._wire import AsyncWire, Method

_USAGE_REPORTS = "virtax.control.usage_reports.UsageReports"
GET = Method(_USAGE_REPORTS, "Get", usage_reports_pb2.GetRequest, usage_reports_pb2.Reporting)


class AsyncUsageReports:
    """The usage reports the cluster sends."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def get(self) -> Reporting:
        """Whether the cluster sends its reports and why, when the leader last sent one, and the report as it would be
        sent this instant; answered by the leader, which a control node that does not lead asks."""
        return read_reporting(await self._wire.unary(GET, usage_reports_pb2.GetRequest()))
