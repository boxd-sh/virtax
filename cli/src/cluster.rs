use clap::{Args, Subcommand, ValueEnum};
use virtax_cluster::proto::{self as model, Health, Membership, Placement, learner};
use virtax_control_api::cluster::{self as api, event::What};
use virtax_machine::proto::Phase;

use crate::Ran;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::json;
use crate::out::{Item, Shown, Table, View};
use crate::shown;

pub const INTERRUPTED: u8 = 130;

pub async fn interruptible<T>(work: impl Future<Output = T>) -> Option<T> {
    tokio::select! {
        done = work => Some(done),
        _ = tokio::signal::ctrl_c() => None,
    }
}

pub fn moment(at: Option<&prost_types::Timestamp>) -> Option<jiff::Timestamp> {
    let at = at?;
    jiff::Timestamp::new(at.seconds, at.nanos).ok()
}

pub fn timestamp(at: jiff::Timestamp) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: at.as_second(),
        nanos: at.subsec_nanosecond(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Control,
    Ingress,
    Worker,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::Ingress => "ingress",
            Self::Worker => "worker",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Joins {
    #[value(help = "runs the machines")]
    Worker,
    #[value(help = "where the outside reaches virtax")]
    Ingress,
}

struct Row {
    name: String,
    kind: Kind,
    at: String,
    membership: Option<&'static str>,
    placement: Option<&'static str>,
    health: Option<&'static str>,
}

fn membership(member: &model::Member) -> Option<&'static str> {
    match Membership::try_from(member.membership).ok()? {
        Membership::Serving => Some("serving"),
        Membership::Draining => Some("draining"),
        Membership::Drained => Some("drained"),
    }
}

fn placement(member: &model::Member) -> Option<&'static str> {
    match Placement::try_from(member.placement?).ok()? {
        Placement::Included => Some("included"),
        Placement::Excluded => Some("excluded"),
    }
}

fn health(member: &model::Member) -> Option<&'static str> {
    match Health::try_from(member.health).ok()? {
        Health::Alive => Some("alive"),
        Health::Dead => Some("dead"),
    }
}

fn control_row(control: &model::Control) -> Row {
    Row {
        name: control.name.clone(),
        kind: Kind::Control,
        at: control.at.clone(),
        membership: None,
        placement: None,
        health: None,
    }
}

fn member_row(member: &model::Member) -> Row {
    let (kind, name, at) = match member.node.as_ref().and_then(|node| node.kind.as_ref()) {
        Some(learner::Kind::Worker(worker)) => {
            (Kind::Worker, worker.name.clone(), worker.at.clone())
        }
        Some(learner::Kind::Ingress(ingress)) => {
            (Kind::Ingress, ingress.name.clone(), ingress.at.clone())
        }
        None => (Kind::Worker, String::new(), String::new()),
    };
    Row {
        name,
        kind,
        at,
        membership: membership(member),
        placement: placement(member),
        health: health(member),
    }
}

fn rows(nodes: &api::NodesAnswer) -> Vec<Row> {
    let mut controls: Vec<Row> = nodes.controls.iter().map(control_row).collect();
    let mut members: Vec<Row> = nodes.members.iter().map(member_row).collect();
    controls.sort_by(|one, other| one.name.cmp(&other.name));
    members.sort_by(|one, other| one.name.cmp(&other.name));
    controls.extend(members);
    controls
}

fn shown(word: Option<&'static str>) -> Shown {
    word.map_or(Shown::None, Shown::from)
}

fn node_table(nodes: &[Row]) -> View {
    View::Table(Table {
        headings: vec![
            "NAME",
            "KIND",
            "ADDRESS",
            "MEMBERSHIP",
            "PLACEMENT",
            "HEALTH",
        ],
        rows: nodes
            .iter()
            .map(|node| {
                vec![
                    node.name.as_str().into(),
                    node.kind.word().into(),
                    node.at.as_str().into(),
                    shown(node.membership),
                    shown(node.placement),
                    shown(node.health),
                ]
            })
            .collect(),
        empty: "No nodes.",
    })
}

fn node_item(node: &Row) -> View {
    View::Item(Item {
        fields: vec![
            ("Name", node.name.as_str().into()),
            ("Kind", node.kind.word().into()),
            ("Address", node.at.as_str().into()),
            ("Membership", shown(node.membership)),
            ("Placement", shown(node.placement)),
            ("Health", shown(node.health)),
        ],
    })
}

fn joined(member: &Row) -> View {
    let what = match member.kind {
        Kind::Worker => "Worker",
        Kind::Ingress | Kind::Control => "Ingress node",
    };
    View::Text(format!("{what} {} joined the cluster.", member.name))
}

#[derive(Args)]
pub struct NodeList {}

#[derive(Args)]
pub struct NodeJoin {
    #[arg(help = "the node's name, as its configuration has it")]
    name: String,
    #[arg(value_enum, help = "worker or ingress")]
    kind: Joins,
    #[arg(help = "where the control nodes reach it: a host name or an IP address, with no port")]
    at: String,
}

#[derive(Args)]
pub struct NodeName {
    #[arg(help = "the node", add = completion::thing(Thing::Node))]
    name: String,
}

#[derive(Args)]
pub struct WorkerName {
    #[arg(help = "the worker", add = completion::thing(Thing::Node))]
    name: String,
}

#[derive(Subcommand)]
pub enum Node {
    #[command(about = "List the cluster's nodes")]
    List(NodeList),
    #[command(about = "Make a worker or an ingress node a member of the cluster")]
    Join(NodeJoin),
    #[command(about = "Show one node")]
    Get(NodeName),
    #[command(about = "Have a draining or drained worker serve again")]
    Undrain(WorkerName),
    #[command(about = "Move every machine off a worker and give it no new ones")]
    Drain(WorkerName),
    #[command(about = "Stop placing machines on a worker; those it has stay")]
    Exclude(WorkerName),
    #[command(about = "Place machines on a worker again")]
    Include(WorkerName),
    #[command(about = "Take a drained worker or an ingress node out of the cluster")]
    Leave(NodeName),
}

const MEMBER: &str = "virtax.cluster.Member";

impl Node {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let out = cx.out;
        let control = &mut cx.control().await?.cluster;
        let (member, says): (model::Member, fn(&Row) -> String) = match self {
            Self::List(_) => {
                let nodes = control.nodes(api::NodesRequest {}).await?.into_inner();
                out.answer(
                    json::of(&nodes, "virtax.control.cluster.NodesAnswer"),
                    node_table(&rows(&nodes)),
                );
                return Ok(0);
            }
            Self::Get(command) => {
                let request = api::NodeRequest { node: command.name };
                let answer = control.node(request).await?.into_inner();
                let row = match &answer.node {
                    Some(api::node_answer::Node::Control(node)) => control_row(node),
                    Some(api::node_answer::Node::Member(node)) => member_row(node),
                    None => {
                        return Err(crate::failure::Failure::unavailable(
                            "the API answered no node",
                        ));
                    }
                };
                out.answer(
                    json::of(&answer, "virtax.control.cluster.NodeAnswer"),
                    node_item(&row),
                );
                return Ok(0);
            }
            Self::Leave(command) => {
                let request = api::LeaveRequest { node: command.name };
                let answer = control.leave(request).await?.into_inner();
                out.answer(
                    json::of(&answer, "virtax.control.cluster.LeaveAnswer"),
                    View::Text(format!("Node {} left the cluster.", answer.left)),
                );
                return Ok(0);
            }
            Self::Join(command) => {
                let kind = match command.kind {
                    Joins::Worker => learner::Kind::Worker(model::Worker {
                        name: command.name,
                        at: command.at,
                    }),
                    Joins::Ingress => learner::Kind::Ingress(model::Ingress {
                        name: command.name,
                        at: command.at,
                    }),
                };
                let request = api::JoinRequest {
                    node: Some(model::Learner { kind: Some(kind) }),
                };
                let member = control.join(request).await?.into_inner();
                let row = member_row(&member);
                out.answer(json::of(&member, MEMBER), joined(&row));
                return Ok(0);
            }
            Self::Undrain(command) => {
                let request = api::UndrainRequest { node: command.name };
                let says = |row: &Row| format!("Worker {} serves again.", row.name);
                (control.undrain(request).await?.into_inner(), says)
            }
            Self::Drain(command) => {
                let request = api::DrainRequest { node: command.name };
                let says = |row: &Row| format!("Worker {} is draining.", row.name);
                (control.drain(request).await?.into_inner(), says)
            }
            Self::Exclude(command) => {
                let request = api::ExcludeRequest { node: command.name };
                let says = |row: &Row| format!("No new machine goes on worker {}.", row.name);
                (control.exclude(request).await?.into_inner(), says)
            }
            Self::Include(command) => {
                let request = api::IncludeRequest { node: command.name };
                let says = |row: &Row| format!("Worker {} takes machines again.", row.name);
                (control.include(request).await?.into_inner(), says)
            }
        };
        out.answer(
            json::of(&member, MEMBER),
            View::Text(says(&member_row(&member))),
        );
        Ok(0)
    }
}

fn phase(phase: i32) -> &'static str {
    match Phase::try_from(phase) {
        Ok(Phase::Stopped) => "stopped",
        Ok(Phase::Running) => "running",
        Ok(Phase::Paused) => "paused",
        Ok(Phase::Hibernated) => "hibernated",
        Err(_) => "",
    }
}

fn what(event: &What) -> &'static str {
    match event {
        What::MachineCreated(_) => "machine-created",
        What::MachineRemoved(_) => "machine-removed",
        What::MachinePhase(_) => "machine-phase",
        What::MachineMoved(_) => "machine-moved",
        What::DiskCreated(_) => "disk-created",
        What::DiskReady(_) => "disk-ready",
        What::DiskRemoved(_) => "disk-removed",
        What::PointCaptured(_) => "point-captured",
        What::PointReady(_) => "point-ready",
        What::PointRemoved(_) => "point-removed",
        What::NetworkCreated(_) => "network-created",
        What::NetworkRemoved(_) => "network-removed",
        What::NodeJoined(_) => "node-joined",
        What::NodeLeft(_) => "node-left",
        What::NodeMembership(_) => "node-membership",
        What::NodeHealth(_) => "node-health",
        What::NodePlacement(_) => "node-placement",
        What::LeaderElected(_) => "leader-elected",
        What::Changed(_) => "changed",
    }
}

fn told(event: &What) -> String {
    let about = match event {
        What::MachinePhase(moved) => {
            return format!(
                "{} {} → {}",
                moved.machine,
                phase(moved.from),
                phase(moved.to)
            );
        }
        What::MachineMoved(moved) => {
            return format!("{} {} → {}", moved.machine, moved.from, moved.to);
        }
        What::MachineCreated(event) => &event.machine,
        What::MachineRemoved(event) => &event.machine,
        What::DiskCreated(event) => &event.disk,
        What::DiskReady(event) => &event.disk,
        What::DiskRemoved(event) => &event.disk,
        What::PointCaptured(event) => &event.point,
        What::PointReady(event) => &event.point,
        What::PointRemoved(event) => &event.point,
        What::NetworkCreated(event) => &event.network,
        What::NetworkRemoved(event) => &event.network,
        What::NodeJoined(event) => &event.node,
        What::NodeLeft(event) => &event.node,
        What::NodeMembership(event) => &event.node,
        What::NodeHealth(event) => &event.node,
        What::NodePlacement(event) => &event.node,
        What::LeaderElected(event) => &event.node,
        What::Changed(event) => &event.id,
    };
    about.clone()
}

fn event_row(event: &api::Event) -> View {
    let time = moment(event.time.as_ref())
        .map(shown::when)
        .unwrap_or_default();
    let (what, told) = event
        .what
        .as_ref()
        .map(|event| (what(event), told(event)))
        .unwrap_or_default();
    View::Row(vec![time, event.at.to_string(), what.to_owned(), told])
}

#[derive(Args)]
pub struct ClusterLeader {}

#[derive(Args)]
pub struct ClusterEvents {
    #[arg(
        long,
        help = "start after this place in the cluster's history, to see what happened since; from now on, unless given"
    )]
    after: Option<u64>,
    #[arg(
        long,
        help = "only what is about this machine",
        add = completion::thing(Thing::Machine)
    )]
    machine: Option<String>,
    #[arg(
        long,
        help = "only what is about this node",
        add = completion::thing(Thing::Node)
    )]
    node: Option<String>,
}

#[derive(Subcommand)]
pub enum Cluster {
    #[command(about = "Show which control node leads, and each new leader as it is elected")]
    Leader(ClusterLeader),
    #[command(about = "Show what happens in the cluster, as it happens")]
    Events(ClusterEvents),
}

impl Cluster {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let out = cx.out;
        let control = &mut cx.control().await?.cluster;
        let streamed = async {
            match self {
                Self::Leader(_) => {
                    let mut leaders = control
                        .leadership(api::LeadershipRequest {})
                        .await?
                        .into_inner();
                    while let Some(now) = leaders.message().await? {
                        let leader = now.leader.clone().unwrap_or_default();
                        out.item(
                            json::of(&now, "virtax.control.cluster.LeadershipAnswer"),
                            View::Text(format!("{} ({}) leads.", leader.name, leader.at)),
                        );
                    }
                }
                Self::Events(command) => {
                    let request = api::EventsRequest {
                        after: command.after,
                        follow: None,
                        machine: command.machine,
                        node: command.node,
                    };
                    let mut events = control.events(request).await?.into_inner();
                    while let Some(event) = events.message().await? {
                        out.item(
                            json::of(&event, "virtax.control.cluster.Event"),
                            event_row(&event),
                        );
                    }
                }
            }
            Ok::<u8, crate::failure::Failure>(0)
        };
        interruptible(streamed).await.unwrap_or(Ok(INTERRUPTED))
    }
}
