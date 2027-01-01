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

/// The entries `cluster`'s log holds, and where it is purged to, as openraft
/// has them: a purge the log held back to the kept state is counted as done.
/// At a start the kept state is the one on disk, so nothing is held back.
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

#[tokio::test(flavor = "multi_thread")]
async fn a_log_past_its_bound_whose_keeps_fail_is_compacted_once_and_again_once_a_keep_succeeds() {
    const MOST: u64 = 64 << 10;
    LOG_HELD_AT_MOST_HERE.set(MOST);
    let keep = tempfile::tempdir().expect("a directory");
    let cluster = started(keep.path()).await;
    let raft = cluster.raft.clone().expect("a control node keeps a log");
    let shared = Arc::clone(cluster.repository().shared().expect("a copy of the state"));
    shared.fail_keeps(true);
    // Every snapshot the node makes, counted as it is made.
    let snapshots = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let counting = tokio::spawn({
        let (mut metrics, snapshots) = (raft.metrics(), Arc::clone(&snapshots));
        async move {
            let mut last = metrics.borrow_watched().snapshot;
            while metrics.changed().await.is_ok() {
                let now = metrics.borrow_watched().snapshot;
                if now != last {
                    snapshots.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    last = now;
                }
            }
        }
    });
    let (bytes, kept) = shared.log_held().expect("the log is followed");
    agreed(&cluster, 0, 3_000).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let failing = snapshots.load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        (1..=2).contains(&failing),
        "{failing} snapshots while every keep fails: a compaction whose purge is held back waits for a keep"
    );
    assert_eq!(
        kept.load(std::sync::atomic::Ordering::Acquire),
        0,
        "nothing is kept while every keep fails"
    );
    let held = *bytes.borrow();
    assert!(
        held > MOST,
        "the purge is held back to the kept state: the log holds {held} bytes"
    );

    shared.fail_keeps(false);
    agreed(&cluster, 3_000, 200).await;
    let held = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let held = *bytes.borrow();
            if held <= MOST {
                return held;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("once a keep succeeds the log is compacted again, under its bound");
    assert!(held <= MOST);
    counting.abort();
    cluster.stop().await;
    drop(cluster);
    LOG_HELD_AT_MOST_HERE.set(crate::raft::LOG_HELD_AT_MOST);
}

/// One of three control nodes, serving the cluster's calls at its address.
struct Up {
    cluster: Arc<Cluster>,
    stop: tokio_util::sync::CancellationToken,
}

async fn up(common: &Common, n: usize, keep: &std::path::Path) -> Up {
    let control = common.controls[n].clone();
    let address: std::net::IpAddr = control.at.as_str().parse().expect("an IP address");
    let cluster = Arc::new(
        Cluster::start(
            Node::Control(control),
            common.clone(),
            &keep.join(format!("ctl-{n}")),
        )
        .await
        .expect("the node starts"),
    );
    let stop = tokio_util::sync::CancellationToken::new();
    for (port, router) in [
        (
            crate::ports::REPLICA,
            tonic::transport::Server::builder().add_service(cluster.replica()),
        ),
        (
            crate::ports::NODES,
            tonic::transport::Server::builder().add_service(cluster.nodes()),
        ),
    ] {
        let at = std::net::SocketAddr::new(address, port);
        tokio::spawn(virtax_program::serve_tcp(router, at, stop.clone()));
        tokio::time::timeout(Duration::from_secs(20), async {
            while tokio::net::TcpStream::connect(at).await.is_err() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the node listens");
    }
    Up { cluster, stop }
}

async fn down(node: Up) {
    node.cluster.stop().await;
    node.stop.cancel();
    drop(node);
    tokio::time::sleep(Duration::from_millis(300)).await;
}

/// Where `cluster`'s log is purged to, once it is purged past `past`.
async fn purged_past(cluster: &Cluster, past: u64) -> u64 {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let (_, Some(purged)) = holding(cluster)
                && purged > past
            {
                return purged;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the log is purged past the stopped node's last entry as the node starts")
}

/// The worker `name` at `address`, as a learner keeping a copy of the
/// state, serving the cluster's calls to it.
async fn learner(common: &Common, address: std::net::Ipv4Addr, keep: &std::path::Path) -> Up {
    let worker = crate::Worker {
        name: crate::NodeName::from(String::from("worker-0")),
        at: crate::NodeAddress::from(address.to_string()),
    };
    let cluster = Arc::new(
        Cluster::start(
            Node::Learner(crate::Learner::Worker(worker)),
            common.clone(),
            &keep.join("worker-0"),
        )
        .await
        .expect("the learner starts"),
    );
    let stop = tokio_util::sync::CancellationToken::new();
    let at = std::net::SocketAddr::new(address.into(), crate::ports::REPLICA);
    tokio::spawn(virtax_program::serve_tcp(
        tonic::transport::Server::builder().add_service(cluster.replica()),
        at,
        stop.clone(),
    ));
    Up { cluster, stop }
}

/// worker-0's join at `at`, as a control node's join puts it in the record
/// before it makes it a learner of the raft.
fn joined(at: std::net::Ipv4Addr) -> Change {
    Change {
        change: Some(change::Change::Join(crate::proto::JoinNode {
            name: String::from("worker-0"),
            at: at.to_string(),
            kind: crate::proto::NodeKind::Worker as i32,
            applies: Some(crate::APPLIES),
            has: Some(virtax_machine::proto::Has {
                architecture: virtax_machine::proto::Architecture::X8664 as i32,
                interrupt_controllers: Vec::new(),
            }),
        })),
    }
}

/// Waits until `cluster` holds `networks` networks and a snapshot past
/// `past`: the state it was sent, installed.
async fn sent_the_state(cluster: &Cluster, networks: usize, past: u64, who: &str) {
    tokio::time::timeout(Duration::from_secs(60), async {
        while cluster
            .repository()
            .agreed()
            .1
            .table::<crate::state::Networks>()
            .len()
            < networks
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{who} holds every row"));
    let raft = cluster.raft.clone().expect("a copy of the state");
    let snapshot = raft
        .wait(Some(Duration::from_secs(20)))
        .metrics(
            |metrics| metrics.snapshot.is_some_and(|at| at.index > past),
            "the state it was sent is installed",
        )
        .await
        .ok()
        .and_then(|metrics| metrics.snapshot.map(|at| at.index));
    assert!(
        snapshot.is_some_and(|at| at > past),
        "{who} was sent the state past {past}: its snapshot is at {snapshot:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn peers_behind_a_purge_at_a_start_and_a_compaction_past_the_bound_are_sent_the_state() {
    const MOST: u64 = 64 << 10;
    const AFTER: u64 = 2_500;
    LOG_HELD_AT_MOST_HERE.set(MOST);
    let [_, b, c, _] = virtax_program::testing::loopback().octets();
    let controls = (1..=3)
        .map(|d| format!("{{ name = \"ctl-{}\", at = \"127.{b}.{c}.{d}\" }}", d - 1))
        .collect::<Vec<_>>()
        .join(", ");
    let common: Common = toml::from_str(&format!(
        "controls = [{controls}]\nkek = \"kek\"\nnode_key = \"node\""
    ))
    .expect("the configuration reads");
    let worker_at = std::net::Ipv4Addr::new(127, b, c, 4);
    let keep = tempfile::tempdir().expect("a directory");
    let mut nodes = Vec::new();
    for n in 0..3 {
        nodes.push(Some(up(&common, n, keep.path()).await));
    }
    let first = Arc::clone(&nodes[0].as_ref().expect("up").cluster);
    agreed(&first, 0, 50).await;
    let third = nodes[2].take().expect("up");
    tokio::time::timeout(Duration::from_secs(20), async {
        while third
            .cluster
            .repository()
            .agreed()
            .1
            .table::<crate::state::Networks>()
            .len()
            < 50
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the third node has the first changes");
    let last = holding(&third.cluster).0 + holding(&third.cluster).1.unwrap_or(0);
    down(third).await;

    // Past the bound many times over while the third node is down: each
    // compaction keeps nothing behind its snapshot.
    agreed(&first, 50, AFTER).await;
    drop(first);
    for node in nodes.iter().flatten() {
        let raft = node.cluster.raft.clone().expect("a log");
        let metrics = raft
            .wait(Some(Duration::from_secs(20)))
            .metrics(
                // A compaction purges up to what was applied as it began, a
                // few entries short of its snapshot at most; openraft's own
                // keeps a thousand behind.
                |metrics| {
                    metrics.snapshot.is_some_and(|at| {
                        at.index > last
                            && metrics.purged.is_some_and(|purged| {
                                purged.index > last && purged.index + 100 >= at.index
                            })
                    })
                },
                "compacted past the bound, with nothing kept behind",
            )
            .await
            .expect("each node still up compacts its log past the bound");
        assert!(
            metrics.last_log_index.unwrap_or(0) < 5_000,
            "by the bound, not by openraft's count"
        );
    }
    // And each purges again at a start.
    for (n, node) in nodes.iter_mut().enumerate().take(2) {
        down(node.take().expect("up")).await;
        let back = up(&common, n, keep.path()).await;
        purged_past(&back.cluster, last).await;
        *node = Some(back);
    }

    let third = up(&common, 2, keep.path()).await;
    sent_the_state(
        &third.cluster,
        50 + AFTER as usize,
        last,
        "the control node back",
    )
    .await;

    // A worker that joins now: the log holds nothing from the start.
    let leading = [&nodes[0], &nodes[1]]
        .into_iter()
        .flatten()
        .map(|node| Arc::clone(&node.cluster))
        .chain(std::iter::once(Arc::clone(&third.cluster)))
        .collect::<Vec<_>>();
    tokio::time::timeout(Duration::from_secs(20), async {
        while cluster_leading(&leading).is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a leader");
    let leader = cluster_leading(&leading).expect("a leader");
    tokio::time::timeout(Duration::from_secs(20), async {
        while leader.proposer().propose(joined(worker_at)).await.is_err() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the worker's join is agreed");
    let worker = learner(&common, worker_at, keep.path()).await;
    leader
        .learns(&crate::Learner::Worker(crate::Worker {
            name: crate::NodeName::from(String::from("worker-0")),
            at: crate::NodeAddress::from(worker_at.to_string()),
        }))
        .await
        .expect("the leader takes the learner");
    sent_the_state(
        &worker.cluster,
        50 + AFTER as usize,
        last,
        "the worker that joined",
    )
    .await;

    worker.stop.cancel();
    worker.cluster.stop().await;
    drop(worker);
    down(third).await;
    for node in nodes.into_iter().flatten() {
        down(node).await;
    }
    LOG_HELD_AT_MOST_HERE.set(crate::raft::LOG_HELD_AT_MOST);
}

fn cluster_leading(clusters: &[Arc<Cluster>]) -> Option<Arc<Cluster>> {
    clusters.iter().find(|cluster| cluster.is_leader()).cloned()
}
