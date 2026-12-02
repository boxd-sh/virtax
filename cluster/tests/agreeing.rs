use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use tonic::transport::Server;
use virtax_cluster::proto::{Change, CreateNetwork, change};
use virtax_cluster::{Cluster, Common, Control, Node, Position, ports};

const PATIENCE: Duration = Duration::from_secs(20);

fn addresses(count: u8) -> Vec<Ipv4Addr> {
    let [_, b, c, _] = virtax_program::testing::loopback().octets();
    (1..=count).map(|d| Ipv4Addr::new(127, b, c, d)).collect()
}

fn common(addresses: &[Ipv4Addr]) -> Common {
    let controls = addresses
        .iter()
        .enumerate()
        .map(|(n, address)| format!("{{ name = \"ctl-{n}\", at = \"{address}\" }}"))
        .collect::<Vec<_>>()
        .join(", ");
    toml::from_str(&format!(
        "controls = [{controls}]\nkek = \"kek\"\nnode_key = \"node\""
    ))
    .expect("the configuration reads")
}

struct Up {
    cluster: Arc<Cluster>,
    stop: CancellationToken,
}

async fn up(common: &Common, n: usize, keep: &Path) -> Up {
    let control: Control = common.controls[n].clone();
    let address: IpAddr = control
        .at
        .as_str()
        .parse()
        .expect("a control node's address is an IP address");
    let cluster = Arc::new(
        Cluster::start(
            Node::Control(control),
            common.clone(),
            &keep.join(format!("ctl-{n}")),
        )
        .await
        .expect("the node starts"),
    );
    let stop = CancellationToken::new();
    tokio::spawn(virtax_program::serve_tcp(
        Server::builder().add_service(cluster.replica()),
        SocketAddr::new(address, ports::REPLICA),
        stop.clone(),
    ));
    tokio::spawn(virtax_program::serve_tcp(
        Server::builder().add_service(cluster.nodes()),
        SocketAddr::new(address, ports::NODES),
        stop.clone(),
    ));
    Up { cluster, stop }
}

fn network(id: &str) -> Change {
    Change {
        change: Some(change::Change::CreateNetwork(CreateNetwork {
            id: id.to_owned(),
            made: None,
            described: None,
            range: None,
        })),
    }
}

async fn propose(cluster: &Cluster, change: Change) -> Position {
    tokio::time::timeout(PATIENCE, async {
        loop {
            match cluster.proposer().propose(change.clone()).await {
                Ok((at, outcome)) => {
                    assert!(outcome.is_some());
                    return at;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    })
    .await
    .expect("a change is agreed in time")
}

async fn reached(cluster: &Cluster, at: Position) {
    tokio::time::timeout(PATIENCE, cluster.repository().reached(at))
        .await
        .expect("the change reaches the node in time");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_control_node_agrees_alone_and_keeps_what_it_agreed() {
    tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let keep = tempfile::tempdir().unwrap();
        let common = common(&addresses(1)[..1]);
        let node = up(&common, 0, keep.path()).await;
        let first = propose(&node.cluster, network("net-1")).await;
        let second = propose(&node.cluster, network("net-2")).await;
        assert!(second > first);
        reached(&node.cluster, second).await;
        node.stop.cancel();
        drop(node);
        tokio::time::sleep(Duration::from_millis(500)).await;

        let again = up(&common, 0, keep.path()).await;
        reached(&again.cluster, second).await;
        let third = propose(&again.cluster, network("net-3")).await;
        assert!(third > second);
        again.stop.cancel();
    })
    .await
    .expect("the test finishes within two minutes");
}

#[tokio::test(flavor = "multi_thread")]
async fn three_control_nodes_agree_and_any_of_them_proposes() {
    tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let keep = tempfile::tempdir().unwrap();
        let common = common(
            &addresses(3)[1..]
                .iter()
                .copied()
                .chain([addresses(4)[3]])
                .collect::<Vec<_>>(),
        );
        let mut nodes = Vec::new();
        for n in 0..3 {
            nodes.push(up(&common, n, keep.path()).await);
        }
        let mut last = Position::default();
        for (n, node) in nodes.iter().enumerate() {
            last = propose(&node.cluster, network(&format!("net-{n}"))).await;
        }
        for node in &nodes {
            reached(&node.cluster, last).await;
            assert!(node.cluster.leader().is_some());
        }
        for node in nodes {
            node.stop.cancel();
        }
    })
    .await
    .expect("the test finishes within two minutes");
}

async fn learner(common: &Common, address: std::net::Ipv4Addr, keep: &Path) -> Up {
    let worker = virtax_cluster::Worker {
        name: virtax_cluster::NodeName::from("worker-0".to_owned()),
        at: virtax_cluster::NodeAddress::from(address.to_string()),
    };
    let cluster = Arc::new(
        Cluster::start(
            Node::Learner(virtax_cluster::Learner::Worker(worker)),
            common.clone(),
            &keep.join("worker-0"),
        )
        .await
        .expect("the learner starts"),
    );
    let stop = CancellationToken::new();
    tokio::spawn(virtax_program::serve_tcp(
        Server::builder().add_service(cluster.replica()),
        SocketAddr::new(address.into(), ports::REPLICA),
        stop.clone(),
    ));
    Up { cluster, stop }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_learner_whose_copy_was_lost_learns_everything_again() {
    tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let keep = tempfile::tempdir().expect("a directory");
        let all = addresses(9);
        let common = common(&all[4..5]);
        let control = up(&common, 0, keep.path()).await;
        let at = all[8];
        let worker = learner(&common, at, keep.path()).await;
        propose(&control.cluster, network("net-0")).await;
        control
            .cluster
            .settled(PATIENCE)
            .await
            .unwrap_or_else(|error| panic!("{error:#}"));
        control
            .cluster
            .learns(&virtax_cluster::Learner::Worker(virtax_cluster::Worker {
                name: virtax_cluster::NodeName::from("worker-0".to_owned()),
                at: virtax_cluster::NodeAddress::from(at.to_string()),
            }))
            .await
            .expect("the leader takes the learner");
        let first = propose(&control.cluster, network("net-1")).await;
        reached(&worker.cluster, first).await;

        worker.stop.cancel();
        drop(worker);
        tokio::time::sleep(Duration::from_millis(500)).await;
        std::fs::remove_dir_all(keep.path().join("worker-0")).expect("the copy is wiped");
        let again = learner(&common, at, keep.path()).await;
        let second = propose(&control.cluster, network("net-2")).await;
        reached(&again.cluster, second).await;
        let (_, state) = again.cluster.repository().agreed();
        assert_eq!(state.networks.len(), 3);
        again.stop.cancel();
        control.stop.cancel();
    })
    .await
    .expect("the test finishes within two minutes");
}

async fn compact(common: &Common, address: Ipv4Addr) {
    let proof = virtax_cluster::proof::NodeProof::new(common.node_key.as_ref());
    let channel = virtax_program::tcp_channel(&address.to_string(), ports::NODES)
        .expect("a channel to the control node");
    let mut nodes =
        virtax_cluster::proto::nodes_client::NodesClient::with_interceptor(channel, proof.carry());
    let compacted = nodes
        .compact(virtax_cluster::proto::CompactRequest {})
        .await
        .expect("the control node compacts its log")
        .into_inner();
    assert!(compacted.purged > 0, "the log is purged up to a snapshot");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_learner_on_an_empty_copy_is_told_of_the_state_a_snapshot_gives_it_with_nothing_agreed_after()
 {
    tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let keep = tempfile::tempdir().expect("a directory");
        let all = addresses(12);
        let common = common(&all[9..10]);
        let control = up(&common, 0, keep.path()).await;
        let at = all[11];
        let worker = learner(&common, at, keep.path()).await;
        propose(&control.cluster, network("net-0")).await;
        control
            .cluster
            .settled(PATIENCE)
            .await
            .unwrap_or_else(|error| panic!("{error:#}"));
        control
            .cluster
            .learns(&virtax_cluster::Learner::Worker(virtax_cluster::Worker {
                name: virtax_cluster::NodeName::from("worker-0".to_owned()),
                at: virtax_cluster::NodeAddress::from(at.to_string()),
            }))
            .await
            .expect("the leader takes the learner");
        let last = propose(&control.cluster, network("net-1")).await;
        reached(&worker.cluster, last).await;
        worker.stop.cancel();
        drop(worker);
        tokio::time::sleep(Duration::from_millis(500)).await;
        std::fs::remove_dir_all(keep.path().join("worker-0")).expect("the copy is wiped");
        compact(&common, all[9]).await;

        let again = learner(&common, at, keep.path()).await;
        let mut moves = again
            .cluster
            .repository()
            .moves()
            .expect("a learner keeps a copy");
        let told = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let moved = moves.moved().await.expect("the learner goes on");
                if moved >= last {
                    return moved;
                }
            }
        })
        .await
        .expect(
            "the learner is told of the state the snapshot gave it, with nothing agreed after it",
        );
        assert!(told >= last);
        let (_, state) = again.cluster.repository().agreed();
        assert_eq!(state.networks.len(), 2);
        again.stop.cancel();
        control.stop.cancel();
    })
    .await
    .expect("the test finishes within two minutes");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_learner_hears_each_change_with_the_trace_it_was_proposed_with() {
    tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let keep = tempfile::tempdir().expect("a directory");
        let all = addresses(14);
        let common = common(&all[12..13]);
        let control = up(&common, 0, keep.path()).await;
        let at = all[13];
        let worker = learner(&common, at, keep.path()).await;
        propose(&control.cluster, network("net-0")).await;
        control
            .cluster
            .settled(PATIENCE)
            .await
            .unwrap_or_else(|error| panic!("{error:#}"));
        control
            .cluster
            .learns(&virtax_cluster::Learner::Worker(virtax_cluster::Worker {
                name: virtax_cluster::NodeName::from("worker-0".to_owned()),
                at: virtax_cluster::NodeAddress::from(at.to_string()),
            }))
            .await
            .expect("the leader takes the learner");
        let first = propose(&control.cluster, network("net-1")).await;
        reached(&worker.cluster, first).await;
        let mut heard = worker.cluster.repository().subscribe().expect("a copy");
        let trace = virtax_program::TraceContext {
            traceparent: "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01".to_owned(),
            tracestate: None,
        };
        let (traced, _) = control
            .cluster
            .proposer()
            .propose_traced(network("net-traced"), Some(trace.clone()))
            .await
            .expect("agreed");
        let agreed = loop {
            let agreed = heard.recv().await.expect("agreed changes");
            if agreed.at == traced {
                break agreed;
            }
        };
        assert_eq!(agreed.trace, Some(trace));
        let state = prost::Message::encode_to_vec(&*worker.cluster.repository().agreed().1);
        assert!(
            !state
                .windows(b"4bf92f3577b34da6".len())
                .any(|at| at == b"4bf92f3577b34da6"),
            "the trace is never kept in the learner's state"
        );
        worker.stop.cancel();
        control.stop.cancel();
    })
    .await
    .expect("the test finishes within two minutes");
}
