#![expect(dead_code, reason = "the views wait for the control API's answers")]

use clap::{Args, Subcommand, ValueEnum};

use crate::Ran;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::Failure;
use crate::out::{Item, Table, View};
use crate::shown;

pub const INTERRUPTED: u8 = 130;

pub async fn interruptible<T>(work: impl Future<Output = T>) -> Option<T> {
    tokio::select! {
        done = work => Some(done),
        _ = tokio::signal::ctrl_c() => None,
    }
}

fn unwired() -> Failure {
    Failure::unavailable("not wired to the API yet")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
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

pub struct NodeShown {
    pub name: String,
    pub kind: Kind,
    pub at: String,
    pub membership: Option<String>,
    pub placement: Option<String>,
    pub health: Option<String>,
}

fn rows(mut controls: Vec<NodeShown>, mut members: Vec<NodeShown>) -> Vec<NodeShown> {
    controls.sort_by(|one, other| one.name.cmp(&other.name));
    members.sort_by(|one, other| one.name.cmp(&other.name));
    controls.extend(members);
    controls
}

fn node_table(nodes: &[NodeShown]) -> View {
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
                    node.membership.clone().into(),
                    node.placement.clone().into(),
                    node.health.clone().into(),
                ]
            })
            .collect(),
        empty: "No nodes.",
    })
}

fn node_item(node: &NodeShown) -> View {
    View::Item(Item {
        fields: vec![
            ("Name", node.name.as_str().into()),
            ("Kind", node.kind.word().into()),
            ("Address", node.at.as_str().into()),
            ("Membership", node.membership.clone().into()),
            ("Placement", node.placement.clone().into()),
            ("Health", node.health.clone().into()),
        ],
    })
}

fn joined(kind: Kind, name: &str) -> View {
    let what = match kind {
        Kind::Worker => "Worker",
        Kind::Ingress | Kind::Control => "Ingress node",
    };
    View::Text(format!("{what} {name} joined the cluster."))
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

fn worker_says(command: &Node, name: &str) -> Option<View> {
    let text = match command {
        Node::Undrain(_) => format!("Worker {name} serves again."),
        Node::Drain(_) => format!("Worker {name} is draining."),
        Node::Exclude(_) => format!("No new machine goes on worker {name}."),
        Node::Include(_) => format!("Worker {name} takes machines again."),
        Node::Leave(_) => format!("Node {name} left the cluster."),
        Node::List(_) | Node::Join(_) | Node::Get(_) => return None,
    };
    Some(View::Text(text))
}

impl Node {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx.control()?;
        match self {
            Self::List(_)
            | Self::Join(_)
            | Self::Get(_)
            | Self::Undrain(_)
            | Self::Drain(_)
            | Self::Exclude(_)
            | Self::Include(_)
            | Self::Leave(_) => Err(unwired()),
        }
    }
}

fn leads(name: &str, at: &str) -> View {
    View::Text(format!("{name} ({at}) leads."))
}

pub enum Told {
    About(String),
    Went {
        about: String,
        from: String,
        to: String,
    },
}

fn told(event: &Told) -> String {
    match event {
        Told::About(about) => about.clone(),
        Told::Went { about, from, to } => format!("{about} {from} → {to}"),
    }
}

fn event_row(time: jiff::Timestamp, at: u64, what: &str, event: &Told) -> View {
    View::Row(vec![
        shown::when(time),
        at.to_string(),
        what.to_owned(),
        told(event),
    ])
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
        let _ = cx.control()?;
        match self {
            Self::Leader(_) | Self::Events(_) => {
                match interruptible(async { Err::<(), Failure>(unwired()) }).await {
                    None => Ok(INTERRUPTED),
                    Some(streamed) => streamed.map(|()| 0),
                }
            }
        }
    }
}
