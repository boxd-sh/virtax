//! What a node keeps of the agreed changes is bounded, however long it runs
//! and however often it is restarted: at a start it lets go of what its
//! kept state holds, and while it runs it compacts its log once its entries
//! pass a set size, however few they are.

use std::sync::Arc;
use std::time::Duration;

use openraft::async_runtime::watch::WatchReceiver;
use tokio::task::JoinSet;

use crate::proto::{Change, CreateNetwork, change};
use crate::raft::LOG_HELD_AT_MOST_HERE;
use crate::{Cluster, Common, Node};

/// The entries openraft keeps behind a snapshot.
const BEHIND: u64 = 1_000;

fn common() -> Common {
    toml::from_str(
        "controls = [{ name = \"ctl-0\", at = \"127.0.9.2\" }]\nkek = \"kek\"\nnode_key = \"node key\"",
    )
    .expect("the configuration reads")
}

async fn started(keep: &std::path::Path) -> Arc<Cluster> {
    let common = common();
    let control = common.controls[0].clone();
    let cluster = Arc::new(
        Cluster::start(Node::Control(control), common, keep)
            .await
            .expect("the control node starts"),
    );
    tokio::time::timeout(Duration::from_secs(20), async {
        while !cluster.is_leader() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("it leads");
    cluster
}

fn network(id: String) -> Change {
    Change {
        change: Some(change::Change::CreateNetwork(CreateNetwork {
            extern_: None,
            own: None,
            id,
            made: None,
            described: None,
            range: None,
        })),
    }
}

/// `count` changes agreed on `cluster`, named from `first` on, a few at a
/// time.
async fn agreed(cluster: &Arc<Cluster>, first: u64, count: u64) {
    let mut proposing = JoinSet::new();
    for n in first..first + count {
        if proposing.len() >= 32 {
            proposing.join_next().await.expect("one").expect("proposed");
        }
        let cluster = Arc::clone(cluster);
        proposing.spawn(async move {
            let change = network(format!("net-{n}"));
            tokio::time::timeout(Duration::from_secs(20), async {
                while cluster.proposer().propose(change.clone()).await.is_err() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("agreed in time");
        });
    }
    while let Some(done) = proposing.join_next().await {
        done.expect("proposed");
    }
}

/// The entries `cluster`'s log holds, and where it is purged to.
fn holding(cluster: &Cluster) -> (u64, Option<u64>) {
    let raft = cluster.raft.as_ref().expect("a control node keeps a log");
    let metrics = raft.metrics().borrow_watched().clone();
    let last = metrics.last_log_index.unwrap_or(0);
    let purged = metrics.purged.map(|log| log.index);
    (last - purged.unwrap_or(0), purged)
}

/// Waits until `cluster`'s log holds `most` entries at most, and says what
/// it holds then, or after `within`.
async fn held_to(cluster: &Cluster, most: u64, within: Duration) -> (u64, Option<u64>) {
    let until = tokio::time::Instant::now() + within;
    loop {
        let held = holding(cluster);
        if held.0 <= most || tokio::time::Instant::now() >= until {
            return held;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_restarted_more_often_than_a_snapshot_s_entries_holds_only_what_comes_after_its_kept_state()
 {
    const BETWEEN: u64 = 4_000;
    let keep = tempfile::tempdir().expect("a directory");
    for start in 0..4 {
        let cluster = started(keep.path()).await;
        if start > 0 {
            let (held, purged) =
                held_to(&cluster, BETWEEN + BEHIND + 10, Duration::from_secs(20)).await;
            assert!(
                held <= BETWEEN + BEHIND + 10,
                "start {start}: the log holds {held} entries, purged to {purged:?}: a start lets go of what its kept state holds, but for the {BEHIND} behind it"
            );
        }
        agreed(&cluster, start * BETWEEN, BETWEEN).await;
        cluster.stop().await;
        drop(cluster);
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let cluster = started(keep.path()).await;
    let (held, purged) = held_to(&cluster, BETWEEN + BEHIND + 10, Duration::from_secs(20)).await;
    assert!(
        held <= 5_000 + BEHIND,
        "after four starts with {BETWEEN} changes between, the log holds {held} entries, purged to {purged:?}"
    );
    assert!(purged.is_some(), "the log was purged at a start");
    cluster.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_log_whose_entries_pass_their_bound_is_compacted_long_before_a_snapshot_s_count() {
    const MOST: u64 = 64 << 10;
    LOG_HELD_AT_MOST_HERE.set(MOST);
    let keep = tempfile::tempdir().expect("a directory");
    let cluster = started(keep.path()).await;
    // Each change is a few dozen bytes in the log: 3,000 of them pass the
    // bound several times over, and stay far below openraft's 5,000.
    agreed(&cluster, 0, 3_000).await;
    let (held, purged) = held_to(&cluster, 2_000, Duration::from_secs(20)).await;
    let purged = purged.expect("the log is purged once its entries pass their bound");
    assert!(
        purged > 0 && held < 2_000,
        "the log holds {held} entries, purged to {purged}"
    );
    let raft = cluster.raft.as_ref().expect("a control node keeps a log");
    let metrics = raft.metrics().borrow_watched().clone();
    assert!(
        metrics.last_log_index.unwrap_or(0) < 5_000,
        "the compaction came from the bound, not from openraft's count"
    );
    cluster.stop().await;
    drop(cluster);
    LOG_HELD_AT_MOST_HERE.set(crate::raft::LOG_HELD_AT_MOST);
}
