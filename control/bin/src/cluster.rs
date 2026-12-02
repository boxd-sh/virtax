use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::Arc;

use tokio::sync::mpsc;
use tokio_stream::Stream;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Code, Request, Response, Status};
use virtax_cluster::proto::{
    Control, DrainNode, ExcludeNode, IncludeNode, JoinNode, LeaveNode, Left, Member, NodeKind,
    State, UndrainNode, change::Change, learner,
};
use virtax_cluster::{Ingress, NodeAddress, NodeName, Worker};
use virtax_control_api::cluster::cluster_server::Cluster as Service;
use virtax_control_api::cluster::{
    DrainRequest, Event, EventsRequest, ExcludeRequest, IncludeRequest, JoinRequest,
    LeadershipAnswer, LeadershipRequest, LeaveAnswer, LeaveRequest, NoSuchNode, NodeAnswer,
    NodeRequest, NodesAnswer, NodesRequest, PoolAnswer, PoolRequest, Totals, TotalsRequest,
    UndrainRequest, VersionAnswer, VersionRequest, changed, event, node_answer,
};

use crate::api::Api;
use crate::failure;

fn no_such_node(node: &str) -> Status {
    failure::failure(
        Code::NotFound,
        "no such node",
        "virtax.control.cluster.NoSuchNode",
        &NoSuchNode {
            node: node.to_owned(),
        },
    )
}

fn member_name(member: &Member) -> &str {
    match member.node.as_ref().and_then(|node| node.kind.as_ref()) {
        Some(learner::Kind::Ingress(ingress)) => &ingress.name,
        Some(learner::Kind::Worker(worker)) => &worker.name,
        None => "",
    }
}

fn given(state: &State) -> Vec<Member> {
    let members = state.members.clone();
    members
        .into_iter()
        .map(|mut member| {
            if matches!(
                member.node.as_ref().and_then(|node| node.kind.as_ref()),
                Some(learner::Kind::Worker(_))
            ) {
                let name = member_name(&member).to_owned();
                member.memory_given = Some(virtax_cluster::apply::memory_given(state, &name));
                if let Some((pool, free)) = virtax_cluster::apply::pool_of(state, &name) {
                    member.pool = Some(pool);
                    member.pool_free = Some(free);
                }
            }
            member
        })
        .collect()
}

fn controls(api: &Api) -> Vec<Control> {
    let builds = api.state().control_builds.clone();
    api.cluster
        .controls()
        .iter()
        .map(|control| Control {
            name: control.name.to_string(),
            at: control.at.to_string(),
            build: builds.get(control.name.as_str()).cloned(),
            held: None,
        })
        .collect()
}

type Stream_<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[tonic::async_trait]
impl Service for Api {
    async fn join(&self, request: Request<JoinRequest>) -> Result<Response<Member>, Status> {
        let node = request
            .into_inner()
            .node
            .and_then(|node| node.kind)
            .ok_or_else(|| {
                Status::invalid_argument("a node that joins is an ingress node or a worker")
            })?;
        let (kind, name, at) = match &node {
            learner::Kind::Ingress(ingress) => (NodeKind::Ingress, &ingress.name, &ingress.at),
            learner::Kind::Worker(worker) => (NodeKind::Worker, &worker.name, &worker.at),
        };
        let member: Member = self
            .propose(Change::Join(JoinNode {
                name: name.clone(),
                at: at.clone(),
                kind: kind as i32,
            }))
            .await?;
        let learner = match node {
            learner::Kind::Ingress(ingress) => virtax_cluster::Learner::Ingress(Ingress {
                name: NodeName::from(ingress.name),
                at: NodeAddress::from(ingress.at),
            }),
            learner::Kind::Worker(worker) => virtax_cluster::Learner::Worker(Worker {
                name: NodeName::from(worker.name),
                at: NodeAddress::from(worker.at),
            }),
        };
        if let Err(error) = self.cluster.learns(&learner).await {
            tracing::warn!(%error, "the leader does not send changes to the new member yet");
        }
        Ok(Response::new(member))
    }

    async fn drain(&self, request: Request<DrainRequest>) -> Result<Response<Member>, Status> {
        let node = request.into_inner().node;
        self.propose(Change::Drain(DrainNode { node }))
            .await
            .map(Response::new)
    }

    async fn exclude(&self, request: Request<ExcludeRequest>) -> Result<Response<Member>, Status> {
        let node = request.into_inner().node;
        self.propose(Change::Exclude(ExcludeNode { node }))
            .await
            .map(Response::new)
    }

    async fn include(&self, request: Request<IncludeRequest>) -> Result<Response<Member>, Status> {
        let node = request.into_inner().node;
        self.propose(Change::Include(IncludeNode { node }))
            .await
            .map(Response::new)
    }

    async fn leave(&self, request: Request<LeaveRequest>) -> Result<Response<LeaveAnswer>, Status> {
        let node = request.into_inner().node;
        let left: Left = self
            .propose(Change::Leave(LeaveNode { node: node.clone() }))
            .await?;
        if let Err(error) = self.cluster.forgets(&NodeName::from(node)).await {
            tracing::warn!(%error, "the leader still sends changes to the node that left");
        }
        Ok(Response::new(LeaveAnswer { left: left.left }))
    }

    async fn pool(&self, _request: Request<PoolRequest>) -> Result<Response<PoolAnswer>, Status> {
        Ok(Response::new(pool::seen(&self.state())))
    }

    async fn totals(&self, _request: Request<TotalsRequest>) -> Result<Response<Totals>, Status> {
        Ok(Response::new(totals(&self.state())))
    }

    async fn version(
        &self,
        _request: Request<VersionRequest>,
    ) -> Result<Response<VersionAnswer>, Status> {
        let state = self.state();
        let build = virtax_cluster::BUILD;
        let controls = state
            .control_builds
            .iter()
            .filter(|(_, theirs)| theirs.as_str() != build)
            .map(|(name, _)| name.clone());
        let members = state
            .members
            .iter()
            .filter(|member| {
                member
                    .build
                    .as_deref()
                    .is_some_and(|theirs| theirs != build)
            })
            .map(|member| member_name(member).to_owned());
        let mut differing: Vec<String> = controls.chain(members).collect();
        differing.sort();
        Ok(Response::new(VersionAnswer {
            build: String::from(build),
            differing,
        }))
    }

    async fn nodes(
        &self,
        _request: Request<NodesRequest>,
    ) -> Result<Response<NodesAnswer>, Status> {
        Ok(Response::new(NodesAnswer {
            controls: controls(self),
            members: given(&self.state()),
            leader: self.cluster.leader().map(|leader| leader.name.to_string()),
        }))
    }

    async fn node(&self, request: Request<NodeRequest>) -> Result<Response<NodeAnswer>, Status> {
        let name = request.into_inner().node;
        if let Some(control) = controls(self)
            .into_iter()
            .find(|control| control.name == name)
        {
            return Ok(Response::new(NodeAnswer {
                node: Some(node_answer::Node::Control(control)),
            }));
        }
        given(&self.state())
            .into_iter()
            .find(|member| member_name(member) == name)
            .map(|member| {
                Response::new(NodeAnswer {
                    node: Some(node_answer::Node::Member(member)),
                })
            })
            .ok_or_else(|| no_such_node(&name))
    }

    async fn undrain(&self, request: Request<UndrainRequest>) -> Result<Response<Member>, Status> {
        let node = request.into_inner().node;
        self.propose(Change::Undrain(UndrainNode { node }))
            .await
            .map(Response::new)
    }

    async fn leadership(
        &self,
        _request: Request<LeadershipRequest>,
    ) -> Result<Response<Stream_<LeadershipAnswer>>, Status> {
        let mut leading = self.cluster.leading();
        let cluster = std::sync::Arc::clone(&self.cluster);
        let (send, receive) = mpsc::channel(8);
        tokio::spawn(async move {
            loop {
                let leader = *leading.borrow_and_update();
                if let Some(control) = leader.and_then(|id| cluster.control_of(id)) {
                    let answer = LeadershipAnswer {
                        leader: Some(Control {
                            name: control.name.to_string(),
                            at: control.at.to_string(),
                            ..Default::default()
                        }),
                    };
                    if send.send(Ok(answer)).await.is_err() {
                        break;
                    }
                }
                if leading.changed().await.is_err() {
                    break;
                }
            }
        });
        Ok(Response::new(Box::pin(
            self.ending(ReceiverStream::new(receive)),
        )))
    }

    async fn events(
        &self,
        request: Request<EventsRequest>,
    ) -> Result<Response<Stream_<Event>>, Status> {
        let request = request.into_inner();
        let follow = request.follow.unwrap_or(true);
        let log = Arc::clone(&self.events);
        let mut seen = log.first(request.after);
        let mut latest = log.watch();
        let (send, receive) = mpsc::channel(64);
        tokio::spawn(async move {
            loop {
                latest.borrow_and_update();
                let (events, upto) = log.since(seen);
                for event in events {
                    if !about(&event, request.machine.as_deref(), request.node.as_deref()) {
                        continue;
                    }
                    if send.send(Ok(event)).await.is_err() {
                        return;
                    }
                }
                seen = upto;
                if !follow || latest.changed().await.is_err() {
                    return;
                }
            }
        });
        Ok(Response::new(Box::pin(
            self.ending(ReceiverStream::new(receive)),
        )))
    }
}

fn about(event: &Event, machine: Option<&str>, node: Option<&str>) -> bool {
    use event::What;
    let (of_machine, of_node): (Option<&str>, Vec<&str>) = match &event.what {
        Some(What::MachineCreated(e)) => (Some(&e.machine), vec![]),
        Some(What::MachineRemoved(e)) => (Some(&e.machine), vec![]),
        Some(What::MachinePhase(e)) => (Some(&e.machine), vec![]),
        Some(What::MachineMoved(e)) => (Some(&e.machine), vec![&e.from, &e.to]),
        Some(What::MachineCalledOff(e)) => (Some(&e.machine), vec![]),
        Some(What::PointCaptured(e)) => (Some(&e.of), vec![]),
        Some(What::PointReady(e)) => (Some(&e.of), vec![]),
        Some(What::PointFailed(e)) => (Some(&e.of), vec![]),
        Some(What::PointRemoved(e)) => (Some(&e.of), vec![]),
        Some(What::NodeJoined(e)) => (None, vec![&e.node]),
        Some(What::NodeLeft(e)) => (None, vec![&e.node]),
        Some(What::NodeMembership(e)) => (None, vec![&e.node]),
        Some(What::NodeHealth(e)) => (None, vec![&e.node]),
        Some(What::NodePlacement(e)) => (None, vec![&e.node]),
        Some(What::LeaderElected(e)) => (None, vec![&e.node]),
        Some(What::Changed(e)) if e.of == changed::Of::Machine as i32 => (Some(&e.id), vec![]),
        Some(What::Changed(e)) if e.of == changed::Of::Node as i32 => (None, vec![&e.id]),
        _ => (None, vec![]),
    };
    machine.is_none_or(|machine| of_machine == Some(machine))
        && node.is_none_or(|node| of_node.contains(&node))
}

fn by_id<T>(things: &[T], id: impl Fn(&T) -> &str) -> BTreeMap<&str, &T> {
    things.iter().map(|thing| (id(thing), thing)).collect()
}

fn changes<T: PartialEq>(
    events: &mut Vec<event::What>,
    of: virtax_control_api::cluster::changed::Of,
    before: &[T],
    after: &[T],
    id: impl Fn(&T) -> &str,
) {
    use virtax_control_api::cluster::Changed;
    let (old, new) = (by_id(before, &id), by_id(after, &id));
    for (id, thing) in &new {
        if old.get(id).is_none_or(|was| was != thing) {
            events.push(event::What::Changed(Changed {
                of: of as i32,
                id: id.to_string(),
                gone: false,
            }));
        }
    }
    for id in old.keys().filter(|id| !new.contains_key(*id)) {
        events.push(event::What::Changed(Changed {
            of: of as i32,
            id: id.to_string(),
            gone: true,
        }));
    }
}

#[cfg(test)]
mod differences_tests;
mod pool;
#[cfg(test)]
mod pool_tests;

pub fn differences(before: &State, after: &State) -> Vec<event::What> {
    use event::What;
    use virtax_control_api::cluster::{
        Changed, DiskCreated, DiskReady, DiskRemoved, MachineCalledOff, MachineCreated,
        MachineMoved, MachinePhase, MachineRemoved, NetworkCreated, NetworkRemoved, NodeHealth,
        NodeJoined, NodeLeft, NodeMembership, NodePlacement, PointCaptured, PointFailed,
        PointReady, PointRemoved, changed, machine_called_off, node_health, node_membership,
        node_placement,
    };
    let mut events = Vec::new();

    let (old, new) = (
        by_id(&before.machines, |m| &m.id),
        by_id(&after.machines, |m| &m.id),
    );
    for (id, machine) in &new {
        match old.get(id) {
            None => events.push(What::MachineCreated(MachineCreated {
                machine: id.to_string(),
            })),
            Some(was) => {
                if was.phase != machine.phase {
                    events.push(What::MachinePhase(MachinePhase {
                        machine: id.to_string(),
                        from: was.phase,
                        to: machine.phase,
                    }));
                }
                if let (Some(from), Some(to)) = (&was.on, &machine.on)
                    && from != to
                {
                    events.push(What::MachineMoved(MachineMoved {
                        machine: id.to_string(),
                        from: from.clone(),
                        to: to.clone(),
                    }));
                }
                if was.phase == machine.phase && was != machine {
                    events.push(What::Changed(Changed {
                        of: changed::Of::Machine as i32,
                        id: id.to_string(),
                        gone: false,
                    }));
                }
            }
        }
    }
    for id in old.keys().filter(|id| !new.contains_key(*id)) {
        events.push(What::MachineRemoved(MachineRemoved {
            machine: id.to_string(),
        }));
    }
    for (machine, off) in &after.called_off {
        let told = before
            .called_off
            .get(machine)
            .is_some_and(|was| was.times == off.times);
        if !told {
            let doing = match off.doing() {
                virtax_cluster::proto::Doing::Move => machine_called_off::Doing::Move,
                virtax_cluster::proto::Doing::Hibernation => machine_called_off::Doing::Hibernation,
                virtax_cluster::proto::Doing::Start => machine_called_off::Doing::Start,
            };
            events.push(What::MachineCalledOff(MachineCalledOff {
                machine: machine.clone(),
                doing: doing.into(),
                why: off.why.clone(),
            }));
        }
    }

    let (old, new) = (
        by_id(&before.disks, |d| &d.id),
        by_id(&after.disks, |d| &d.id),
    );
    for (id, disk) in &new {
        match old.get(id) {
            None => events.push(What::DiskCreated(DiskCreated {
                disk: id.to_string(),
            })),
            Some(was) if !was.ready && disk.ready => events.push(What::DiskReady(DiskReady {
                disk: id.to_string(),
            })),
            Some(was) if was != disk => events.push(What::Changed(Changed {
                of: changed::Of::Disk as i32,
                id: id.to_string(),
                gone: false,
            })),
            Some(_) => {}
        }
    }
    for id in old.keys().filter(|id| !new.contains_key(*id)) {
        events.push(What::DiskRemoved(DiskRemoved {
            disk: id.to_string(),
        }));
    }

    let (old, new) = (
        by_id(&before.points, |p| &p.id),
        by_id(&after.points, |p| &p.id),
    );
    for (id, point) in &new {
        match old.get(id) {
            None => events.push(What::PointCaptured(PointCaptured {
                point: id.to_string(),
                of: point.of.clone(),
            })),
            Some(was) if !was.ready && point.ready => events.push(What::PointReady(PointReady {
                point: id.to_string(),
                of: point.of.clone(),
            })),
            Some(was) if was.failed.is_none() && point.failed.is_some() => {
                events.push(What::PointFailed(PointFailed {
                    point: id.to_string(),
                    of: point.of.clone(),
                    why: point.failed.clone().unwrap_or_default(),
                }));
            }
            Some(was) if was != point => events.push(What::Changed(Changed {
                of: changed::Of::Point as i32,
                id: id.to_string(),
                gone: false,
            })),
            Some(_) => {}
        }
    }
    for (id, point) in old.iter().filter(|(id, _)| !new.contains_key(*id)) {
        events.push(What::PointRemoved(PointRemoved {
            point: id.to_string(),
            of: point.of.clone(),
        }));
    }

    let (old, new) = (
        by_id(&before.networks, |n| &n.id),
        by_id(&after.networks, |n| &n.id),
    );
    for (id, network) in &new {
        match old.get(id) {
            None => events.push(What::NetworkCreated(NetworkCreated {
                network: id.to_string(),
            })),
            Some(was) if was != network => events.push(What::Changed(Changed {
                of: changed::Of::Network as i32,
                id: id.to_string(),
                gone: false,
            })),
            Some(_) => {}
        }
    }
    for id in old.keys().filter(|id| !new.contains_key(*id)) {
        events.push(What::NetworkRemoved(NetworkRemoved {
            network: id.to_string(),
        }));
    }

    let (old, new) = (
        by_id(&before.members, member_name),
        by_id(&after.members, member_name),
    );
    for (name, member) in &new {
        match old.get(name) {
            None => events.push(What::NodeJoined(NodeJoined {
                node: name.to_string(),
            })),
            Some(was) => {
                if was.membership != member.membership {
                    events.push(What::NodeMembership(NodeMembership {
                        node: name.to_string(),
                        to: match member.membership() {
                            virtax_cluster::proto::Membership::Serving => {
                                node_membership::To::Serving
                            }
                            virtax_cluster::proto::Membership::Draining => {
                                node_membership::To::Draining
                            }
                            virtax_cluster::proto::Membership::Drained => {
                                node_membership::To::Drained
                            }
                        } as i32,
                    }));
                }
                if was.health != member.health {
                    events.push(What::NodeHealth(NodeHealth {
                        node: name.to_string(),
                        to: match member.health() {
                            virtax_cluster::proto::Health::Alive => node_health::To::Alive,
                            virtax_cluster::proto::Health::Dead => node_health::To::Dead,
                        } as i32,
                    }));
                }
                let told = was.membership != member.membership
                    || was.health != member.health
                    || was.placement != member.placement;
                if !told && was != member {
                    events.push(What::Changed(Changed {
                        of: changed::Of::Node as i32,
                        id: name.to_string(),
                        gone: false,
                    }));
                }
                if was.placement != member.placement {
                    events.push(What::NodePlacement(NodePlacement {
                        node: name.to_string(),
                        to: match member.placement() {
                            virtax_cluster::proto::Placement::Included => {
                                node_placement::To::Included
                            }
                            virtax_cluster::proto::Placement::Excluded => {
                                node_placement::To::Excluded
                            }
                        } as i32,
                    }));
                }
            }
        }
    }
    for name in old.keys().filter(|name| !new.contains_key(*name)) {
        events.push(What::NodeLeft(NodeLeft {
            node: name.to_string(),
        }));
    }

    for (name, build) in &after.control_builds {
        if before.control_builds.get(name) != Some(build) {
            events.push(What::Changed(Changed {
                of: changed::Of::Node as i32,
                id: name.clone(),
                gone: false,
            }));
        }
    }
    changes(
        &mut events,
        changed::Of::Store,
        &before.stores,
        &after.stores,
        |kept| kept.store.as_ref().map_or("", |store| store.id.as_str()),
    );
    changes(
        &mut events,
        changed::Of::Credential,
        &before.credentials,
        &after.credentials,
        |kept| {
            kept.credential
                .as_ref()
                .map_or("", |credential| credential.id.as_str())
        },
    );
    changes(
        &mut events,
        changed::Of::Port,
        &before.ports,
        &after.ports,
        |port| &port.id,
    );
    changes(
        &mut events,
        changed::Of::Gateway,
        &before.gateways,
        &after.gateways,
        |kept| {
            kept.gateway
                .as_ref()
                .map_or("", |gateway| gateway.id.as_str())
        },
    );
    changes(
        &mut events,
        changed::Of::Host,
        &before.hosts,
        &after.hosts,
        |host| &host.id,
    );
    changes(
        &mut events,
        changed::Of::Zone,
        &before.zones,
        &after.zones,
        |zone| &zone.id,
    );
    changes(
        &mut events,
        changed::Of::Certificate,
        &before.certificates,
        &after.certificates,
        |kept| {
            kept.certificate
                .as_ref()
                .map_or("", |certificate| certificate.id.as_str())
        },
    );
    events
}

/// What the cluster as a whole has and uses: the workers' processors and
/// memory as they told them, and the pool as [`pool::seen`] gives it.
pub fn totals(state: &State) -> Totals {
    let workers: Vec<&virtax_cluster::proto::Member> = state
        .members
        .iter()
        .filter(|member| {
            matches!(
                member.node.as_ref().and_then(|node| node.kind.as_ref()),
                Some(virtax_cluster::proto::learner::Kind::Worker(_))
            )
        })
        .collect();
    let pool = pool::seen(state);
    Totals {
        workers: u32::try_from(workers.len()).unwrap_or(u32::MAX),
        machines: u32::try_from(state.machines.len()).unwrap_or(u32::MAX),
        cpus: workers
            .iter()
            .filter_map(|member| member.cpus)
            .map(u64::from)
            .sum(),
        memory: workers
            .iter()
            .filter_map(|member| member.memory_total)
            .sum(),
        memory_used: workers
            .iter()
            .filter_map(|member| member.memory_in_use)
            .sum(),
        pool: pool.volumes.iter().map(|volume| volume.size).sum(),
        pool_used: pool.volumes.iter().map(|volume| volume.used).sum(),
    }
}

#[cfg(test)]
mod totals_tests;
