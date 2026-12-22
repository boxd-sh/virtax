from __future__ import annotations

import asyncio

import pytest

import virtax
from virtax._proto.virtax.cluster import cluster_pb2
from virtax._proto.virtax.control import machine_pb2, network_pb2
from virtax._proto.virtax.machine import model_pb2
from virtax._sync._wire import Method

_NETWORK = Method("virtax.control.network.Network", "Create", network_pb2.CreateRequest, model_pb2.Network)
_MACHINE = Method("virtax.control.machine.Machine", "Create", machine_pb2.CreateRequest, cluster_pb2.Placed)


def machine_with_net(client: virtax.Client, net: str = "eth0") -> str:
    """A running oci machine with one net, made through the wire: client.machine is another area's."""
    disk = client.disk.create(virtax.GiB, wait=True)
    network = client._wire.unary(_NETWORK, network_pb2.CreateRequest())
    request = machine_pb2.CreateRequest()
    request.start.oci.disk = disk.id
    request.start.oci.size.cpus = 1
    request.start.oci.size.memory = virtax.GiB
    request.start.oci.inside.run.command.append("/bin/true")
    device = request.devices.add()
    device.net.name = net
    device.net.network = network.id
    return str(client._wire.unary(_MACHINE, request).id)


def test_port(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        machine = machine_with_net(client)
        made = client.port.allocate(
            "public",
            "tcp",
            port=2001,
            to=virtax.Target(machine=machine, net="eth0", port=80),
            from_=["192.0.2.0/24"],
            name="web",
            labels={"a": "b"},
            tags=["t"],
        )
        assert (made.port, made.protocol, made.range, made.name) == (2001, "tcp", "public", "web")
        assert made.to == virtax.Target(machine=machine, net="eth0", port=80)
        assert made.from_ == ("192.0.2.0/24",)
        assert made.labels == {"a": "b"} and made.tags == ("t",)
        spanned = client.port.allocate(
            "public", "udp", address="198.51.100.1", port=virtax.PortRange(from_=3000, to=3010)
        )
        assert spanned.address == "198.51.100.1" and 3000 <= spanned.port <= 3010 and spanned.to is None
        assert spanned.from_ == ()

        assert client.port.get(made) == made
        assert {one.id for one in client.port.list(machine=machine)} == {made.id}
        assert made.id in {one.id for one in client.port.list(range="public", labels={"a": "b"})}
        assert spanned.id not in {one.id for one in client.port.list(name="web")}

        assert client.port.update(made, name="renamed").name == "renamed"
        pointed = client.port.point(made, to=virtax.Target(machine=machine, net="eth0", port=8080))
        assert pointed.to is not None and pointed.to.port == 8080
        assert client.port.point(made).to is None
        assert client.port.allow(made, from_=["203.0.113.7"]).from_ == ("203.0.113.7",)
        assert client.port.allow(made).from_ == ()
        assert client.port.release(made) == made.id
        assert client.port.release(spanned.id) == spanned.id

        with pytest.raises(virtax.Missing) as missing:
            client.port.get(made)
        assert isinstance(missing.value.failure, virtax.NoSuchPort) and missing.value.failure.port == made.id
        with pytest.raises(virtax.Invalid) as hosts:
            client.port.allocate("web", "tcp")
        assert isinstance(hosts.value.failure, virtax.NotForPorts)
        with pytest.raises(virtax.Invalid) as outside:
            client.port.allocate("public", "tcp", port=80)
        assert isinstance(outside.value.failure, virtax.PortNotGiven) and outside.value.failure.port == 80
        with pytest.raises(virtax.Invalid) as block:
            client.port.allocate("public", "tcp", from_=["not a block"])
        assert isinstance(block.value.failure, virtax.NotABlock) and block.value.failure.block == "not a block"
        with pytest.raises(virtax.Missing) as no_machine:
            client.port.allocate("public", "tcp", to=virtax.Target(machine="mch_nothere", net="eth0", port=80))
        assert isinstance(no_machine.value.failure, virtax.NoSuchMachine)


def test_port_refused_before_sent(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        with pytest.raises(ValueError, match="port"):
            client.port.allocate("public", "tcp", port=1 << 32)
        with pytest.raises(TypeError, match="port"):
            client.port.allocate("public", "tcp", port=True)
        with pytest.raises(ValueError, match="protocol"):
            client.port.allocate("public", "icmp")  # type: ignore[arg-type]
        with pytest.raises(TypeError, match="from_"):
            client.port.allocate("public", "tcp", from_="192.0.2.0/24")


def test_port_not_a_port(control: str) -> None:
    with virtax.Client(control, proof="vk_test") as client:
        with pytest.raises(virtax.Invalid) as refused:
            client.port.allocate("public", "tcp", port=virtax.PortRange(from_=70000, to=70001))
        assert isinstance(refused.value.failure, virtax.NotAPort)
        assert refused.value.failure.ports == virtax.PortRange(from_=70000, to=70001)


def test_asyncio_port(control: str) -> None:
    async def run() -> None:
        async with virtax.AsyncClient(control, proof="vk_test") as client:
            made = await client.port.allocate("public", "tcp")
            assert (await client.port.get(made.id)).port == made.port
            assert await client.port.release(made) == made.id

    asyncio.run(run())
