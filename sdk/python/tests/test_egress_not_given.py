"""A net given without an egress sends none: the cluster takes it as everything, or, for a machine made from a point,
as what the net of its name let out at the point. A cluster before that reads none as everything. One given goes as
given."""

from __future__ import annotations

import virtax
from virtax._proto.virtax.control import machine_pb2

from .fake import serving

CREATE = "virtax.control.machine.Machine/Create"


def test_a_net_without_an_egress_sends_none_and_one_with_it_sends_it() -> None:
    with serving() as (fake, at), virtax.Client(at) as client:
        client.machine.create(
            virtax.FromPoint(point="pnt_1", disk="dsk_1"),
            devices=[
                virtax.NetDevice(network="net_1", name="main"),
                virtax.NetDevice(network="net_1", name="back", egress=False),
            ],
        )
        (sent,) = fake.called(CREATE)
        nets = {
            device.net.name: device.net
            for device in machine_pb2.CreateRequest.FromString(sent).devices
            if device.WhichOneof("kind") == "net"
        }
        assert not nets["main"].HasField("egress")
        assert nets["back"].HasField("egress") and nets["back"].egress.everything is False
