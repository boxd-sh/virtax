use std::time::Duration;

use anyhow::anyhow;
use openraft::ServerState;

use crate::Cluster;

impl Cluster {
    /// Waits, at most `within`, until this node leads and a quorum has
    /// committed an entry of its own term: before that its raft refuses
    /// every change of who is in the cluster.
    pub async fn settled(&self, within: Duration) -> anyhow::Result<()> {
        let raft = self
            .raft
            .as_ref()
            .ok_or_else(|| anyhow!("not a control node"))?;
        raft.wait(Some(within))
            .metrics(
                |metrics| {
                    metrics.state == ServerState::Leader
                        && metrics
                            .cluster_committed
                            .as_ref()
                            .is_some_and(|committed| {
                                committed.committed_leader_id().term == metrics.current_term
                            })
                },
                "leads with an entry of its term committed",
            )
            .await
            .map_err(|error| {
                anyhow!(
                    "the control node did not lead with an entry of its own term committed within {within:?}, so it cannot change who is in the cluster: {error}"
                )
            })?;
        Ok(())
    }
}
