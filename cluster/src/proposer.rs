use tonic::transport::Channel;

use crate::configuration::Common;
use crate::node::NodeName;
use crate::proto::{nodes_client::NodesClient, nodes_server};
use crate::{Change, NODES_PORT, Position};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("no control node is leading right now")]
pub struct NoLeader;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Usage {
    pub load: f64,
    pub cpu: f64,
    pub memory: f64,
}

pub struct Proposer {
    from: NodeName,
    up: Vec<NodesClient<Channel>>,
}

impl Proposer {
    pub(crate) fn new(from: NodeName, common: &Common) -> Result<Self, virtax_program::Error> {
        let up = common
            .controls
            .iter()
            .map(|control| {
                virtax_program::tcp_channel(control.at.as_str(), NODES_PORT).map(NodesClient::new)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { from, up })
    }

    pub fn from(&self) -> &NodeName {
        &self.from
    }

    pub fn controls(&self) -> &[NodesClient<Channel>] {
        &self.up
    }

    pub async fn propose(&self, change: Change) -> Result<Position, NoLeader> {
        match change {}
    }
}

pub struct Nodes;

impl nodes_server::Nodes for Nodes {}

pub fn nodes() -> nodes_server::NodesServer<Nodes> {
    nodes_server::NodesServer::new(Nodes)
}
