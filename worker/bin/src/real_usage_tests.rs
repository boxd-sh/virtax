use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use virtax_cluster::{Common, Learner, Node, NodeAddress, NodeName, Usage, ports};

use super::{Fitted, Real};
use crate::cluster::Cluster as _;

const PATIENCE: Duration = Duration::from_secs(20);

/// This test process's own addresses on loopback, one prefix for all of them.
static PREFIX: std::sync::LazyLock<Ipv4Addr> =
    std::sync::LazyLock::new(virtax_program::testing::loopback);

fn at(d: u8) -> Ipv4Addr {
    let [_, b, c, _] = PREFIX.octets();
    Ipv4Addr::new(127, b, c, d)
}

/// Three control nodes at `first` and the two addresses after it.
fn common(first: u8) -> Common {
    let controls = (0..3)
        .map(|n| format!("{{ name = \"ctl-{n}\", at = \"{}\" }}", at(first + n)))
        .collect::<Vec<_>>()
        .join(", ");
    toml::from_str(&format!(
        "controls = [{controls}]\nkek = \"kek\"\nnode_key = \"node key\""
    ))
    .expect("the configuration reads")
}

struct Up {
    cluster: Arc<virtax_cluster::Cluster>,
    stop: CancellationToken,
}

fn serve(cluster: &virtax_cluster::Cluster, at: &str, control: bool, stop: &CancellationToken) {
    let address: IpAddr = at.parse().expect("an IP address");
    tokio::spawn(virtax_program::serve_tcp(
        tonic::transport::Server::builder().add_service(cluster.replica()),
        SocketAddr::new(address, ports::REPLICA),
        stop.clone(),
    ));
    if control {
        tokio::spawn(virtax_program::serve_tcp(
            tonic::transport::Server::builder().add_service(cluster.nodes()),
            SocketAddr::new(address, ports::NODES),
            stop.clone(),
        ));
    }
}

async fn up(common: &Common, n: usize, keep: &Path) -> Up {
    let control = common.controls[n].clone();
    let cluster = Arc::new(
        virtax_cluster::Cluster::start(
            Node::Control(control.clone()),
            common.clone(),
            &keep.join(control.name.as_str()),
        )
        .await
        .expect("the control node starts"),
    );
    let stop = CancellationToken::new();
    serve(&cluster, control.at.as_str(), true, &stop);
    Up { cluster, stop }
}

async fn down(control: &Up) {
    control.stop.cancel();
    control.cluster.stop().await;
}

async fn leading(controls: &[&Up]) -> Arc<virtax_cluster::Cluster> {
    tokio::time::timeout(PATIENCE, async {
        loop {
            if let Some(leader) = controls.iter().find(|up| up.cluster.is_leader()) {
                return Arc::clone(&leader.cluster);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("a control node leads")
}

fn worker(at: Ipv4Addr) -> Learner {
    Learner::Worker(virtax_cluster::Worker {
        name: NodeName::from("worker-0".to_owned()),
        at: NodeAddress::from(at.to_string()),
    })
}

async fn start_worker(
    common: &Common,
    at: Ipv4Addr,
    keep: &Path,
    stop: &CancellationToken,
) -> Arc<Real> {
    let real = Real::start(
        Node::Learner(worker(at)),
        common.clone(),
        &keep.join("worker-0"),
        Vec::new(),
        Fitted {
            kernel: "/kernel".into(),
            command_line: String::new(),
            firmware: None,
            inside: None,
            kek: None,
        },
    )
    .await
    .expect("the worker starts");
    serve(real.cluster(), &at.to_string(), false, stop);
    real
}

async fn joined(leader: &virtax_cluster::Cluster, worker_at: Ipv4Addr, real: &Real) {
    tokio::time::timeout(PATIENCE, async {
        while let Err(error) = leader.learns(&worker(worker_at)).await {
            tracing::info!("the leader does not take the worker in yet: {error:#}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        while real.cluster().leader().is_none() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the worker learns from the leader");
}

fn usage() -> Usage {
    Usage {
        load: 0.5,
        cpu: 0.25,
        memory: 0.75,
        cpus: 8,
        memory_total: 32 << 30,
        memory_in_use: None,
        memory_reclaimable: None,
        memory_put_away: None,
        put_away_room: None,
        disk: None,
        disk_used: None,
        disk_unpushed: None,
        disk_cached: None,
    }
}

fn seen(cluster: &virtax_cluster::Cluster) -> Option<Instant> {
    cluster
        .seen()
        .lock()
        .expect("the seen nodes are not poisoned")
        .get("worker-0")
        .copied()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_leader_hears_a_worker_while_the_first_control_node_follows_and_after_the_leader_changes()
 {
    crate::probe_log();
    let keep = tempfile::tempdir().unwrap();
    let common = common(210);
    let stop = CancellationToken::new();
    let (second, third) = (
        up(&common, 1, keep.path()).await,
        up(&common, 2, keep.path()).await,
    );
    let leader = leading(&[&second, &third]).await;
    let first = up(&common, 0, keep.path()).await;
    let worker_at = at(213);
    let real = start_worker(&common, worker_at, keep.path(), &stop).await;
    joined(&leader, worker_at, &real).await;
    assert_ne!(
        real.cluster()
            .leader()
            .map(|control| control.name.as_str().to_owned()),
        Some("ctl-0".to_owned()),
        "the first control node does not lead"
    );

    let before = Instant::now();
    real.usage(usage()).await;
    assert!(
        seen(&leader).is_some_and(|seen| seen >= before),
        "the leader hears the worker, not the first control node in its stead"
    );
    assert_eq!(
        first.cluster.usage().lock().unwrap().get("worker-0"),
        None,
        "while the worker knows the leader its usage goes to the leader alone"
    );

    let (gone, left) = if leader.node().name().as_str() == "ctl-1" {
        (&second, [&first, &third])
    } else {
        (&third, [&first, &second])
    };
    down(gone).await;
    let changed = Instant::now();
    let allowed = Duration::from_secs(common.dead_after.0);
    let heard = tokio::time::timeout(allowed, async {
        loop {
            real.usage(usage()).await;
            if let Some(leader) = left.iter().find(|up| up.cluster.is_leader())
                && seen(&leader.cluster).is_some_and(|seen| seen > changed)
            {
                return leader.cluster.node().name().as_str().to_owned();
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .expect("the new leader hears the worker well before it could find it dead");
    assert_ne!(heard, gone.cluster.node().name().as_str());
    assert!(
        changed.elapsed() < allowed / 3,
        "the new leader hears the worker within a few seconds of the change, not after {:?}",
        changed.elapsed()
    );

    stop.cancel();
    for control in left {
        down(control).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_that_knows_no_leader_reaches_it_while_the_first_control_node_is_down() {
    crate::probe_log();
    let keep = tempfile::tempdir().unwrap();
    let common = common(215);
    let stop = CancellationToken::new();
    let (second, third) = (
        up(&common, 1, keep.path()).await,
        up(&common, 2, keep.path()).await,
    );
    let leader = leading(&[&second, &third]).await;
    let worker_at = at(218);
    let real = start_worker(&common, worker_at, keep.path(), &stop).await;
    assert!(
        real.cluster().leader().is_none(),
        "no leader has sent the worker anything yet"
    );

    let before = Instant::now();
    real.usage(usage()).await;
    assert!(
        before.elapsed() < Duration::from_secs(5),
        "the control node that is down holds the report up for {:?}",
        before.elapsed()
    );
    assert!(
        seen(&leader).is_some_and(|seen| seen >= before),
        "the leader hears a worker that knows no leader though the first control node is down"
    );
    for control in [&second, &third] {
        assert!(
            seen(&control.cluster).is_some_and(|seen| seen >= before),
            "a worker that knows no leader tells every control node that answers"
        );
    }

    joined(&leader, worker_at, &real).await;
    let before = Instant::now();
    real.usage(usage()).await;
    assert!(
        seen(&leader).is_some_and(|seen| seen >= before),
        "the leader goes on hearing the worker once it knows the leader"
    );

    stop.cancel();
    down(&second).await;
    down(&third).await;
}
