"""The cluster itself: client.cluster."""

from __future__ import annotations

from virtax import _given
from virtax._common import ref
from virtax._convert import decode, encode
from virtax._failures import Unavailable
from virtax._ids import MachineId, NodeName
from virtax._io import aio as io
from virtax._proto.virtax.cluster import cluster_pb2 as model_pb2
from virtax._proto.virtax.control import cluster_pb2
from virtax._types.cluster import (
    Applies,
    Changed,
    Control,
    Event,
    Ingress,
    Learner,
    MachineMoved,
    Member,
    Node,
    NodesAnswer,
    PoolAnswer,
    Totals,
    VersionAnswer,
    Worker,
    read_control,
    read_event,
    read_member,
    read_node,
    read_nodes,
)

from ._wire import AsyncStream, AsyncWire, Method

_CLUSTER = "virtax.control.cluster.Cluster"
JOIN = Method(_CLUSTER, "Join", cluster_pb2.JoinRequest, model_pb2.Member)
DRAIN = Method(_CLUSTER, "Drain", cluster_pb2.DrainRequest, model_pb2.Member)
EXCLUDE = Method(_CLUSTER, "Exclude", cluster_pb2.ExcludeRequest, model_pb2.Member)
INCLUDE = Method(_CLUSTER, "Include", cluster_pb2.IncludeRequest, model_pb2.Member)
LEAVE = Method(_CLUSTER, "Leave", cluster_pb2.LeaveRequest, cluster_pb2.LeaveAnswer)
NODES = Method(_CLUSTER, "Nodes", cluster_pb2.NodesRequest, cluster_pb2.NodesAnswer)
NODE = Method(_CLUSTER, "Node", cluster_pb2.NodeRequest, cluster_pb2.NodeAnswer)
UNDRAIN = Method(_CLUSTER, "Undrain", cluster_pb2.UndrainRequest, model_pb2.Member)
LEADERSHIP = Method(_CLUSTER, "Leadership", cluster_pb2.LeadershipRequest, cluster_pb2.LeadershipAnswer)
EVENTS = Method(_CLUSTER, "Events", cluster_pb2.EventsRequest, cluster_pb2.Event)
VERSION = Method(_CLUSTER, "Version", cluster_pb2.VersionRequest, cluster_pb2.VersionAnswer)
POOL = Method(_CLUSTER, "Pool", cluster_pb2.PoolRequest, cluster_pb2.PoolAnswer)
TOTALS = Method(_CLUSTER, "Totals", cluster_pb2.TotalsRequest, cluster_pb2.Totals)

NodeRef = Control | Worker | Ingress | str
"""A node, as the SDK gave it or by its name."""

FOLLOWED_WITHIN = 10.0
"""How long the events a wait follows are given to start before the wait fails, TimedOut, having asked nothing."""
FOLLOWED_AGAIN = 0.25
"""The pause before events that ended or broke under a wait are followed again."""


def node_name(node: NodeRef, field: str) -> str:
    """The name of NODE, given as its name or as the node itself as the SDK gave it."""
    if isinstance(node, str):
        return node
    found = getattr(node, "name", None)
    if not isinstance(found, str):
        raise TypeError(f"{field} must be a node's name or a node the SDK gave, not {node!r}")
    return found


class _AsyncFollowing:
    """The cluster's events about one machine or one node, followed for a wait from before it asks anything.

    `open` starts the first stream, which has to start within ten seconds or the wait fails, TimedOut, having asked
    nothing. `next` gives the next event about the thing; when the stream ends or breaks it is followed again, after
    the last event seen, and `next` gives None: what happened in between may not all be told, so the thing is to be
    read again. A thing whose id is known only once it is made is given afterwards, as `machine`."""

    def __init__(self, wire: AsyncWire, *, machine: str | None = None, node: str | None = None) -> None:
        self._wire = wire
        self.machine = machine
        self.node = node
        self.last: int | None = None
        self._events: AsyncStream[Event] | None = None
        self._asked: tuple[str | None, str | None] = (None, None)

    async def _follow(self) -> AsyncStream[Event]:
        request = cluster_pb2.EventsRequest(follow=True)
        if self.last is not None:
            request.after = self.last
        if self.machine is not None:
            request.machine = self.machine
        if self.node is not None:
            request.node = self.node
        events = await self._wire.stream(EVENTS, request, read_event, within=FOLLOWED_WITHIN)
        self._asked = (self.machine, self.node)
        return events

    async def open(self) -> None:
        self._events = await self._follow()

    def _about(self, event: Event) -> bool:
        if (self.machine, self.node) == self._asked:
            return True
        if self.machine is not None:
            told = getattr(event, "machine", None) or getattr(event, "of", None)
            if isinstance(event, Changed):
                told = event.id if event.of == "machine" else None
            if told != self.machine:
                return False
        if self.node is not None:
            if isinstance(event, MachineMoved):
                return self.node in (event.from_, event.to)
            told = event.id if isinstance(event, Changed) and event.of == "node" else getattr(event, "node", None)
            if told != self.node:
                return False
        return True

    async def next(self) -> Event | None:
        """The next event about the thing, or None once its events have been followed again."""
        while True:
            if self._events is None:
                await io.sleep(FOLLOWED_AGAIN)
                try:
                    self._events = await self._follow()
                except Unavailable:
                    continue
                return None
            try:
                event = await self._events.__anext__()
            except (StopAsyncIteration, Unavailable):
                await self._events.aclose()
                self._events = None
                continue
            self.last = event.at
            if self._about(event):
                return event

    async def aclose(self) -> None:
        if self._events is not None:
            await self._events.aclose()
            self._events = None

    async def __aenter__(self) -> _AsyncFollowing:
        await self.open()
        return self

    async def __aexit__(self, *_: object) -> None:
        await self.aclose()


class AsyncCluster:
    """The cluster itself: its nodes, its leader, its events, the rules and build it runs, and what it has."""

    def __init__(self, wire: AsyncWire) -> None:
        self._wire = wire

    async def join(self, node: Learner, *, applies: Applies | None = None) -> Member:
        """Proposes that NODE becomes a member that learns; from then on the leader sends it every change. A node
        whose build cannot apply the agreed rules is not made a member, nor one under the name of a control node; a
        join under the name of a member already there answers that member as it is.

        `applies` is the rules the node's build can apply; when not given, what the node itself has said to the
        control nodes before it asked, and the first rules only when it has said nothing."""
        if not isinstance(node, Learner):
            raise TypeError(f"node must be a virtax.Learner, not {node!r}")
        request = cluster_pb2.JoinRequest()
        joining: model_pb2.Worker | model_pb2.Ingress
        if node.kind == "worker":
            joining = request.node.worker
        elif node.kind == "ingress":
            joining = request.node.ingress
        else:
            raise ValueError(f"node.kind: {node.kind!r} is not one of 'worker', 'ingress'")
        joining.name = _given.text("node.name", node.name)
        joining.at = _given.text("node.at", node.at)
        if applies is not None:
            encode(request.applies, applies, "applies.")
        return read_member(await self._wire.unary(JOIN, request))

    async def drain(self, node: NodeRef, *, wait: bool = False) -> Member:
        """Proposes that the worker is draining: it takes no new machines, and the leader has every machine that runs
        or is paused on it moved to another worker, a few at a time. It is drained when no machine is on it any more.
        A machine that no other worker covers stays where it is, running, and says why in its waiting; the worker
        stays draining until such machines are stopped, removed or moved.

        Given `wait=True` it answers once the worker is drained, with the worker as it is then: it follows the
        node's events from before the call is made and reads the node at each, with no time limit of its own; giving
        the wait up gives up only the wait, never the drain."""
        request = cluster_pb2.DrainRequest(node=node_name(node, "node"))
        if not wait:
            return read_member(await self._wire.unary(DRAIN, request))
        async with _AsyncFollowing(self._wire, node=request.node) as following:
            await self._wire.unary(DRAIN, request)
            now = await self.node(request.node)
            while not (isinstance(now, Worker) and now.membership == "drained"):
                await following.next()
                now = await self.node(request.node)
            return now

    async def exclude(self, node: NodeRef) -> Member:
        """Proposes that placement no longer picks the worker for a machine, whether new, waking or moving; the
        machines it has stay on it and go on running."""
        request = cluster_pb2.ExcludeRequest(node=node_name(node, "node"))
        return read_member(await self._wire.unary(EXCLUDE, request))

    async def include(self, node: NodeRef) -> Member:
        """Proposes that placement may pick the worker again."""
        request = cluster_pb2.IncludeRequest(node=node_name(node, "node"))
        return read_member(await self._wire.unary(INCLUDE, request))

    async def leave(self, node: NodeRef) -> NodeName:
        """Proposes that a drained worker, or an ingress node as it is, is no longer a member. The connections through
        an ingress node that leaves are cut, and the addresses it held are held by no node until another node's
        configuration names them. Answers the name of the node that left."""
        answer = await self._wire.unary(LEAVE, cluster_pb2.LeaveRequest(node=node_name(node, "node")))
        return NodeName(answer.left)

    async def nodes(self) -> NodesAnswer:
        """The control nodes and every member, as this node's repository has them, and which control node leads
        now."""
        return read_nodes(await self._wire.unary(NODES, cluster_pb2.NodesRequest()))

    async def node(self, node: NodeRef) -> Node:
        """One node, a control node or a member."""
        return read_node(await self._wire.unary(NODE, cluster_pb2.NodeRequest(node=node_name(node, "node"))))

    async def undrain(self, node: NodeRef) -> Member:
        """Proposes that a draining or a drained worker serves again and takes new machines; the machines that have
        moved off it stay where they are."""
        request = cluster_pb2.UndrainRequest(node=node_name(node, "node"))
        return read_member(await self._wire.unary(UNDRAIN, request))

    async def leadership(self) -> AsyncStream[Control]:
        """The leader now, then each new leader as it is elected."""
        return await self._wire.stream(LEADERSHIP, cluster_pb2.LeadershipRequest(), lambda m: read_control(m.leader))

    async def events(
        self,
        *,
        after: int | None = None,
        follow: bool | None = None,
        machine: MachineId | str | None = None,
        node: NodeRef | None = None,
    ) -> AsyncStream[Event]:
        """What happens in the cluster, in order: what has happened since `after`, and then, unless it is told not to
        follow (it follows unless told), each thing as it happens. Without `after` it starts from now. Only what is
        about one machine or one node, when one is given."""
        request = cluster_pb2.EventsRequest()
        if after is not None:
            request.after = _given.uint64("after", after)
        if follow is not None:
            request.follow = _given.flag("follow", follow)
        if machine is not None:
            request.machine = ref(machine, "machine")
        if node is not None:
            request.node = node_name(node, "node")
        return await self._wire.stream(EVENTS, request, read_event)

    async def version(self) -> VersionAnswer:
        """The build of the control node that answers, so that a caller can record what it talked to and tell when
        the cluster has changed under it; and the rules the cluster applies changes by, with what holds a raise
        back."""
        return decode(VersionAnswer, await self._wire.unary(VERSION, cluster_pb2.VersionRequest()))

    async def pool(self) -> PoolAnswer:
        """Every volume of the pool in the order of their names, with how much of it is used and handed out and by
        which worker, as this node's repository has it; the workers' own disks are told with each worker."""
        return decode(PoolAnswer, await self._wire.unary(POOL, cluster_pb2.PoolRequest()))

    async def totals(self) -> Totals:
        """What the cluster as a whole has and uses, added up from this node's repository."""
        return decode(Totals, await self._wire.unary(TOTALS, cluster_pb2.TotalsRequest()))
