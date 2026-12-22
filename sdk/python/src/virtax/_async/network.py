"""The networks of the cluster: client.network."""

from __future__ import annotations

import builtins
from collections.abc import Mapping, Sequence

from virtax import _given
from virtax._common import describe, matching, ref
from virtax._convert import encode
from virtax._ids import NetworkId
from virtax._proto.virtax.control import network_pb2
from virtax._proto.virtax.machine import model_pb2
from virtax._types.network import Evpn, EvpnChange, Extern, ExternChange, Network, read_network

from ._wire import AsyncWire, Method

_NETWORK = "virtax.control.network.Network"
CREATE = Method(_NETWORK, "Create", network_pb2.CreateRequest, model_pb2.Network)
GET = Method(_NETWORK, "Get", network_pb2.GetRequest, model_pb2.Network)
LIST = Method(_NETWORK, "List", network_pb2.ListRequest, network_pb2.ListAnswer)
UPDATE = Method(_NETWORK, "Update", network_pb2.UpdateRequest, model_pb2.Network)
REMOVE = Method(_NETWORK, "Remove", network_pb2.RemoveRequest, network_pb2.RemoveAnswer)

NetworkRef = Network | str
"""A network, as the SDK gave it or by its id."""


def _targets(message: model_pb2.Targets, field: str, targets: object) -> None:
    if isinstance(targets, str) or not isinstance(targets, (list, tuple)):
        raise TypeError(f"{field} must be a list of route targets, not {targets!r}")
    message.SetInParent()
    message.targets.extend(_given.text(f"{field}[{index}]", one) for index, one in enumerate(targets))


class AsyncNetworks:
    """The networks of the cluster."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def create(
        self,
        *,
        range: str | None = None,
        extern: Extern | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> Network:
        """Proposes a new network, with an id of its own.

        With `range`, outside addresses written as an address and a prefix length such as 10.30.0.0/24, its nets are
        given addresses from that range and no other net of its scope ever is; when not given they are picked from the
        rest of the cluster's addresses, net by net. With `extern` (a virtax.Evpn) the network is connected to a
        routed network outside the cluster, then and never afterwards: its range is the caller's to choose from the
        routed network's own addresses, and has to be given. What the caller says of the fabric is judged for its
        form alone; nothing asks the fabric whether there is such a routed network. A connected network is made
        whether or not any worker's host has an endpoint in a fabric yet: until one has, no machine can be given a net
        on it."""
        request = network_pb2.CreateRequest()
        if range is not None:
            request.range = _given.text("range", range)
        if extern is not None:
            if not isinstance(extern, Evpn):
                raise TypeError(f"extern must be a virtax.Evpn, not {extern!r}")
            request.extern.SetInParent()
            request.extern.evpn.SetInParent()
            encode(request.extern.evpn, extern, "extern.")
        describe(request.described, name, labels, tags)
        return read_network(await self._wire.unary(CREATE, request))

    async def get(self, network: NetworkRef) -> Network:
        """One network, as this node's repository has it; a connected network with what the cluster's hosts last said
        of it."""
        return read_network(await self._wire.unary(GET, network_pb2.GetRequest(network=ref(network, "network"))))

    async def list(
        self,
        *,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> builtins.list[Network]:
        """Every network, each as `get` answers it; fewer when the request narrows the list to those of this very
        name, every one of these labels and every one of these tags."""
        request = network_pb2.ListRequest()
        matching(request.matching, name, labels, tags)
        answer = await self._wire.unary(LIST, request)
        return [read_network(one) for one in answer.networks]

    async def update(
        self,
        network: NetworkRef,
        *,
        extern: ExternChange | None = None,
        name: str | None = None,
        labels: Mapping[str, str] | None = None,
        tags: Sequence[str] | None = None,
    ) -> Network:
        """Proposes that the network's name, labels or tags are each as given, what is not given staying as it is;
        and, with `extern` (a virtax.EvpnChange), that a connected network imports or exports the targets given from
        now on, each list whole in place of the one it had. Every host takes in and announces by the new targets from
        the change on; no machine of the network is stopped or moved for it. A list that is given is not empty. The
        network's number in the fabric and its kind cannot be changed, and a network of the cluster's own cannot be
        connected afterwards (NotConnected)."""
        request = network_pb2.UpdateRequest(network=ref(network, "network"))
        if extern is not None:
            if not isinstance(extern, EvpnChange):
                raise TypeError(f"extern must be a virtax.EvpnChange, not {extern!r}")
            evpn = request.extern.evpn
            evpn.SetInParent()
            if extern.import_ is not None:
                _targets(getattr(evpn, "import"), "extern.import_", extern.import_)
            if extern.export is not None:
                _targets(evpn.export, "extern.export", extern.export)
        describe(request.described, name, labels, tags)
        return read_network(await self._wire.unary(UPDATE, request))

    async def remove(self, network: NetworkRef) -> NetworkId:
        """Proposes that a network no machine has a net on is gone. Answers the id of the network removed."""
        answer = await self._wire.unary(REMOVE, network_pb2.RemoveRequest(network=ref(network, "network")))
        return NetworkId(answer.removed)
