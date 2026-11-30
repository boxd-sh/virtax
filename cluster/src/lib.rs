pub mod configuration;
pub mod node;
pub mod proposer;
pub mod replica;
pub mod repository;

use virtax_machine::{Machine, MachineName, Phase};

pub use configuration::{Common, Configuration};
pub use node::{Control, Ingress, Learner, Member, Node, NodeAddress, NodeName, Worker};
pub use proposer::{NoLeader, Proposer, Usage};
pub use repository::Repository;

pub mod proto {
    tonic::include_proto!("virtax.cluster");
}

pub mod ports {
    pub const NODES: u16 = 7401;
    pub const REPLICA: u16 = 7402;
    pub const WORKERS: u16 = 7403;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Position(u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agreed {
    pub change: Change,
    pub at: Position,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub machine: Machine,
    pub on: NodeName,
    pub phase: Phase,
    pub wanted: Phase,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub machine: MachineName,
    pub wanted: Phase,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    pub machine: MachineName,
    pub to: Phase,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct State {
    pub members: Vec<Member>,
    pub machines: Vec<Placed>,
}

pub struct Cluster {
    node: Node,
    common: Common,
    repository: Repository,
    proposer: Proposer,
}

impl Cluster {
    pub fn new(node: Node, common: Common) -> Result<Self, virtax_program::Error> {
        let proposer = Proposer::new(node.name().clone(), &common)?;
        Ok(Self {
            node,
            common,
            repository: Repository::new(),
            proposer,
        })
    }

    pub fn node(&self) -> &Node {
        &self.node
    }

    pub fn controls(&self) -> &[Control] {
        &self.common.controls
    }

    pub fn repository(&self) -> &Repository {
        &self.repository
    }

    pub fn proposer(&self) -> &Proposer {
        &self.proposer
    }

    pub fn replica(&self) -> proto::replica_server::ReplicaServer<replica::Replica> {
        proto::replica_server::ReplicaServer::new(replica::Replica)
    }
}
