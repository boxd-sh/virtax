from __future__ import annotations

import asyncio

import pytest

import virtax


def test_license(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        seen = client.license.get()
        assert seen == virtax.LicenseSeen(cluster=None, state=virtax.LicenseNone())
        with pytest.raises(virtax.Invalid) as refused:
            client.license.install("not a license")
        match refused.value.failure:
            case virtax.NotTaken(why=why):
                assert why == "not-a-license"
            case other:
                raise AssertionError(other)
        with pytest.raises(virtax.Unavailable) as waiting:
            client.license.install("virtax-lic1_abc")
        assert isinstance(waiting.value.failure, virtax.RulesNotAgreed)
        with pytest.raises(virtax.Missing) as missing:
            client.license.remove()
        assert isinstance(missing.value.failure, virtax.NoLicense)


def test_asyncio_license(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="vk_test") as client:
            assert isinstance((await client.license.get()).state, virtax.LicenseNone)

    asyncio.run(run())


def test_read_a_license_held() -> None:
    from google.protobuf.timestamp_pb2 import Timestamp

    from virtax._proto.virtax.control import license_pb2, usage_reports_pb2
    from virtax._types.license import read_license_seen
    from virtax._types.usage_reports import read_reporting

    seen = license_pb2.LicenseSeen(cluster="c-1")
    held = seen.expiring_soon.license
    held.id, held.licensee, held.grace = "lic_1", "Ada Ltd", 14
    held.expires.CopyFrom(Timestamp(seconds=86400))
    held.features.append(license_pb2.FEATURE_USAGE_REPORTS_OPT_OUT)
    match read_license_seen(seen):
        case virtax.LicenseSeen(cluster="c-1", state=virtax.LicenseHeld(state="expiring-soon", license=license)):
            assert license.licensee == "Ada Ltd" and license.grace == 14 and license.terms is None
            assert license.features == ("usage-reports-opt-out",) and license.expires.day == 2
        case other:
            raise AssertionError(other)
    rejected = license_pb2.LicenseSeen()
    rejected.rejected.why = license_pb2.REJECTION_BAD_SIGNATURE
    assert read_license_seen(rejected).state == virtax.LicenseRejected(why="bad-signature")

    reporting = usage_reports_pb2.Reporting(sent=True, because=usage_reports_pb2.BECAUSE_NO_OPT_OUT)
    reporting.next.cluster = "c-1"
    reporting.next.license.grace.id = "lic_1"
    reporting.next.nodes.add(kind=usage_reports_pb2.NODE_KIND_WORKER, cpus=8)
    read = read_reporting(reporting)
    assert read.sent and read.because == "no-opt-out" and read.last is None and read.next is not None
    assert read.next.license == virtax.ReportLicenseHeld(
        state="grace", id=virtax.LicenseId("lic_1"), licensee="", features=()
    )
    assert read.next.nodes == (virtax.NodeSize(kind="worker", cpus=8, memory=None),)
    reporting.next.license.rejected.SetInParent()
    assert read_reporting(reporting).next.license == virtax.ReportLicenseNone(state="rejected")  # type: ignore[union-attr]
