pub const BUILD: &str = env!("VIRTAX_CLUSTER_BUILD");

pub mod apply;
pub mod configuration;
pub mod heard;
pub mod kek;
pub mod node;
pub mod proof;
pub mod proposer;
pub mod raft;
pub mod replica;
pub mod repository;
#[cfg(feature = "testing")]
mod testing;
mod traced;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

pub use configuration::{Common, Configuration, IngressConfig, Overcommit, Own, WorkerConfig};
pub use node::{Control, Ingress, Learner, Member, Node, NodeAddress, NodeName, Worker};
use openraft::BasicNode;
use openraft::async_runtime::watch::WatchReceiver;
pub use proposer::{NotProposed, Proposer, Seen, Usage, Usages, never_proposed};
pub use repository::{Moves, Repository};

use crate::proof::NodeProof;
use crate::raft::Raft;

pub use virtax_cluster_proto as proto;

pub mod ports {
    pub const NODES: u16 = 7401;
    pub const REPLICA: u16 = 7402;
    pub const WORKERS: u16 = 7403;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Position(pub u64);

#[derive(Debug, Clone, PartialEq)]
pub struct Agreed {
    pub change: proto::Change,
    pub at: Position,
    pub trace: Option<virtax_program::TraceContext>,
}

#[derive(Debug, thiserror::Error)]
pub enum Unstarted {
    #[error(transparent)]
    Channel(#[from] virtax_program::Error),
    #[error(transparent)]
    Raft(#[from] raft::Unstarted),
}

/// How long a stopping node waits for its state to be kept.
const STOPPING: std::time::Duration = std::time::Duration::from_secs(5);

pub struct Cluster {
    node: Node,
    common: Common,
    proof: NodeProof,
    raft: Option<Raft>,
    repository: Arc<Repository>,
    proposer: Arc<Proposer>,
    usage: Usages,
    seen: Seen,
    heard: Arc<heard::Heard>,
    _raft_metrics: Option<raft::metrics::MetricsGuard>,
}

impl Cluster {
    /// Stops this node's part in the cluster: its state is kept on disk as it
    /// is applied, so that the node starts again from there.
    pub async fn stop(&self) {
        let Some(raft) = &self.raft else {
            return;
        };
        if let Err(error) = raft.shutdown().await {
            tracing::warn!(%error, "the node's part in the cluster did not stop cleanly");
        }
        if !self.repository.stopped(STOPPING).await {
            tracing::warn!(
                "the node's state was not kept as it stopped: it starts again from its log"
            );
        }
    }

    pub fn new(node: Node, common: Common) -> Result<Self, virtax_program::Error> {
        let proof = NodeProof::new(common.node_key.as_ref());
        let proposer = Proposer::new(node.name().clone(), &common, &proof, None)?;
        Ok(Self {
            node,
            common,
            proof,
            raft: None,
            repository: Arc::new(Repository::new(None)),
            proposer: Arc::new(proposer),
            usage: Usages::default(),
            seen: Seen::default(),
            heard: Arc::default(),
            _raft_metrics: None,
        })
    }

    pub async fn start(node: Node, common: Common, keep: &Path) -> Result<Self, Unstarted> {
        let proof = NodeProof::new(common.node_key.as_ref());
        let (raft, shared) =
            raft::start(node.name(), keep, raft::Network::new(proof.clone())).await?;
        if let Node::Control(_) = node {
            let voters: BTreeMap<u64, BasicNode> = common
                .controls
                .iter()
                .map(|control| (raft::id(&control.name), BasicNode::new(control.at.as_str())))
                .collect();
            if let Err(error) = raft.initialize(voters).await {
                tracing::debug!(%error, "the cluster was started before");
            }
        }
        let proposer = Proposer::new(node.name().clone(), &common, &proof, Some(raft.clone()))?;
        let repository = Arc::new(Repository::new(Some(shared)));
        let raft_metrics = raft::metrics::observe(&raft, &common.controls, Arc::clone(&repository));
        Ok(Self {
            node,
            common,
            proof,
            raft: Some(raft),
            repository,
            proposer: Arc::new(proposer),
            usage: Usages::default(),
            seen: Seen::default(),
            heard: Arc::default(),
            _raft_metrics: Some(raft_metrics),
        })
    }

    pub fn node(&self) -> &Node {
        &self.node
    }

    pub fn common(&self) -> &Common {
        &self.common
    }

    pub fn controls(&self) -> &[Control] {
        &self.common.controls
    }

    pub fn repository(&self) -> &Arc<Repository> {
        &self.repository
    }

    pub fn proposer(&self) -> &Arc<Proposer> {
        &self.proposer
    }

    pub fn usage(&self) -> &Usages {
        &self.usage
    }

    pub fn seen(&self) -> &Seen {
        &self.seen
    }

    pub fn leader(&self) -> Option<&Control> {
        let raft = self.raft.as_ref()?;
        let leader = heard::effective(
            raft.metrics().borrow_watched().current_leader,
            raft::id(self.node.name()),
            &self.heard,
        )?;
        self.common
            .controls
            .iter()
            .find(|control| raft::id(&control.name) == leader)
    }

    pub fn leading(&self) -> tokio::sync::watch::Receiver<Option<u64>> {
        match &self.raft {
            Some(raft) => {
                let mut metrics = raft.metrics();
                let (me, heard) = (raft::id(self.node.name()), Arc::clone(&self.heard));
                let (send, receive) = tokio::sync::watch::channel(heard::effective(
                    metrics.borrow_watched().current_leader,
                    me,
                    &heard,
                ));
                tokio::spawn(async move {
                    let mut tick = tokio::time::interval(heard::LEADER_LOST_AFTER / 8);
                    loop {
                        tokio::select! {
                            changed = metrics.changed() => if changed.is_err() { break },
                            _ = tick.tick() => {}
                        }
                        let leader =
                            heard::effective(metrics.borrow_watched().current_leader, me, &heard);
                        send.send_if_modified(|known| {
                            let changed = *known != leader;
                            *known = leader;
                            changed
                        });
                        if send.is_closed() {
                            break;
                        }
                    }
                });
                receive
            }
            None => tokio::sync::watch::channel(None).1,
        }
    }

    pub fn control_of(&self, id: u64) -> Option<&Control> {
        self.common
            .controls
            .iter()
            .find(|control| raft::id(&control.name) == id)
    }

    pub fn is_leader(&self) -> bool {
        self.raft.as_ref().is_some_and(Raft::is_leader)
    }

    pub async fn learns(&self, learner: &Learner) -> Result<(), anyhow::Error> {
        let raft = self
            .raft
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("not a control node"))?;
        let (name, at) = match learner {
            Learner::Ingress(Ingress { name, at }) | Learner::Worker(Worker { name, at }) => {
                (name, at)
            }
        };
        raft.add_learner(raft::id(name), BasicNode::new(at.as_str()), false)
            .await?;
        Ok(())
    }

    pub async fn forgets(&self, name: &NodeName) -> Result<(), anyhow::Error> {
        let raft = self
            .raft
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("not a control node"))?;
        raft.change_membership(
            openraft::ChangeMembers::RemoveNodes([raft::id(name)].into()),
            false,
        )
        .await?;
        Ok(())
    }

    pub fn replica(
        &self,
    ) -> tonic::service::interceptor::InterceptedService<
        proto::replica_server::ReplicaServer<replica::Replica>,
        proof::Check,
    > {
        let check = match self.raft {
            Some(_) => self.proof.check(),
            None => NodeProof::default().check(),
        };
        proto::replica_server::ReplicaServer::with_interceptor(
            replica::Replica::new(self.raft.clone(), Arc::clone(&self.heard)),
            check,
        )
    }

    pub fn nodes(
        &self,
    ) -> tonic::service::interceptor::InterceptedService<
        proto::nodes_server::NodesServer<proposer::Nodes>,
        proof::Check,
    > {
        proto::nodes_server::NodesServer::with_interceptor(
            proposer::nodes(
                Arc::clone(&self.proposer),
                Arc::clone(&self.usage),
                Arc::clone(&self.seen),
                self.common.ranges.clone(),
                Arc::clone(&self.repository),
            ),
            self.proof.check(),
        )
    }
}
