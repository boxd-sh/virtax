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
        .expect("the change reaches the node in time")
        .expect("the node is not held up");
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
        let state = worker.cluster.repository().agreed().1.encode();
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

fn from_image(disk: &str) -> Change {
    Change {
        change: Some(change::Change::DiskFromImage(
            virtax_cluster::proto::DiskFromImage {
                id: disk.to_owned(),
                image: String::from("alpine:3.20"),
                live: format!("{disk}-live"),
                ..Default::default()
            },
        )),
    }
}

/// A worker's stamped report that `disk`'s image resolved to a digest: an
/// image, a making with its digest, and the worker's stamp.
fn resolved(disk: &str) -> Change {
    Change {
        change: Some(change::Change::Reported(virtax_cluster::proto::Reported {
            reported: Some(virtax_cluster::proto::reported::Reported::Resolved(
                virtax_cluster::proto::reported::Resolved {
                    disk: disk.to_owned(),
                    digest: format!("sha256:{}", "ab".repeat(32)),
                },
            )),
            by: String::from("worker-9"),
            incarnation: 1,
            sequence: 1,
            made_of: None,
        })),
    }
}

/// A node of `name` joins: a worker, or an ingress node for a name that
/// starts with "ingress".
fn joined(name: &str) -> Change {
    let kind = match name.starts_with("ingress") {
        true => virtax_cluster::proto::NodeKind::Ingress,
        false => virtax_cluster::proto::NodeKind::Worker,
    };
    Change {
        change: Some(change::Change::Join(virtax_cluster::proto::JoinNode {
            name: name.to_owned(),
            at: String::from("10.0.0.9"),
            kind: kind as i32,
            applies: None,
        })),
    }
}

fn account(issuer: &str, credential: u8) -> Change {
    Change {
        change: Some(change::Change::AcmeAccount(
            virtax_cluster::proto::AcmeAccount {
                issuer: issuer.to_owned(),
                directory: format!("https://{issuer}.example/dir"),
                credentials: vec![credential],
            },
        )),
    }
}

/// A machine on `worker-9` (joined before, and never running) captured at
/// point `pnt-1`, which it reports taken: the changes that make a point and
/// what was taken of it.
fn captured_and_taken() -> Vec<Change> {
    use virtax_cluster::proto;
    use virtax_cluster::proto::reported::Reported;
    use virtax_machine::proto as model;
    let reported = |reported: Reported| {
        change::Change::Reported(proto::Reported {
            reported: Some(reported),
            ..Default::default()
        })
    };
    [
        change::Change::CreateNetwork(CreateNetwork {
            id: String::from("net-1"),
            made: None,
            described: None,
            range: None,
        }),
        change::Change::CreateDisk(proto::CreateDisk {
            id: String::from("dsk-1"),
            made: None,
            size: 1 << 30,
            described: None,
            live: String::from("dsk-1-live"),
            base: String::from("dsk-1-base"),
        }),
        reported(Reported::Ready(proto::ReadyDisk {
            disk: String::from("dsk-1"),
            size: 0,
            says: None,
        })),
        change::Change::CreateMachine(proto::CreateMachine {
            id: String::from("mch-1"),
            made: None,
            start: Some(model::Start {
                from: Some(model::start::From::Efi(model::FromEfi {
                    disk: String::from("dsk-1"),
                    size: Some(model::Size {
                        cpus: 2,
                        memory: 1 << 30,
                        most: None,
                    }),
                })),
            }),
            described: None,
            devices: vec![proto::NewDevice {
                kind: Some(proto::new_device::Kind::Net(proto::NewNet {
                    name: String::from("eth0"),
                    network: String::from("net-1"),
                    address: String::from("10.1.0.2"),
                    egress: None,
                    names: Vec::new(),
                    pick_from: String::new(),
                    kept: Vec::new(),
                })),
            }],
            on: String::from("worker-9"),
        }),
        reported(Reported::Transition(proto::Transition {
            machine: String::from("mch-1"),
            to: model::Phase::Running as i32,
            on: String::new(),
        })),
        change::Change::CaptureMachine(proto::CaptureMachine {
            machine: String::from("mch-1"),
            point: String::from("pnt-1"),
            made: None,
            described: None,
            disks: vec![proto::CapturedDisk {
                name: String::from(virtax_cluster::apply::BOOT_BLOCK),
                disk: String::from("dsk-2"),
                live: String::from("dsk-2-live"),
            }],
        }),
        reported(Reported::Taken(proto::TakenHere {
            point: String::from("pnt-1"),
            of: Some(proto::Taken::default()),
            machine: String::new(),
        })),
    ]
    .into_iter()
    .map(|change| Change {
        change: Some(change),
    })
    .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_learner_given_the_leader_s_state_by_a_snapshot_holds_every_row_of_every_held_kind() {
    tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let keep = tempfile::tempdir().expect("a directory");
        let all = addresses(17);
        let common = common(&all[14..15]);
        let control = up(&common, 0, keep.path()).await;
        let at = all[16];
        let worker = learner(&common, at, keep.path()).await;
        propose(&control.cluster, account("le", 1)).await;
        propose(&control.cluster, account("zs", 2)).await;
        for name in ["worker-9", "ingress-9"] {
            propose(&control.cluster, joined(name)).await;
            }
        for change in captured_and_taken() {
            propose(&control.cluster, change).await;
        }
        for disk in ["dsk-a", "dsk-b"] {
            propose(&control.cluster, from_image(disk)).await;
        }
        propose(&control.cluster, resolved("dsk-a")).await;
        control
            .cluster
            .learns(&virtax_cluster::Learner::Worker(virtax_cluster::Worker {
                name: virtax_cluster::NodeName::from("worker-0".to_owned()),
                at: virtax_cluster::NodeAddress::from(at.to_string()),
            }))
            .await
            .expect("the leader takes the learner");
        let last = propose(&control.cluster, network("net-0")).await;
        reached(&worker.cluster, last).await;
        worker.stop.cancel();
        drop(worker);
        tokio::time::sleep(Duration::from_millis(500)).await;
        std::fs::remove_dir_all(keep.path().join("worker-0")).expect("the copy is wiped");
        compact(&common, all[14]).await;

        let again = learner(&common, at, keep.path()).await;
        reached(&again.cluster, last).await;
        let (_, leader) = control.cluster.repository().agreed();
        let (_, learned) = again.cluster.repository().agreed();
        let written = leader.encode();
        for held in virtax_cluster::proto::HELD_FIELDS {
            let number = virtax_cluster::proto::STATE_FIELDS
                .iter()
                .find(|(name, _)| name == held)
                .map(|(_, number)| *number)
                .expect("a field of the state");
            let mut left = written.as_slice();
            let mut rows = 0;
            while !left.is_empty() {
                let (field, wire) =
                    prost::encoding::decode_key(&mut left).expect("the state's bytes");
                rows += usize::from(field == number);
                prost::encoding::skip_field(wire, field, &mut left, Default::default())
                    .expect("the state's bytes");
            }
            assert!(
                rows > 0,
                "every kind held as a table has rows in the leader's state, {held} too: make one above"
            );
        }
        let issuers = |state: &virtax_cluster::state::State| -> Vec<String> {
            state
                .table::<virtax_cluster::state::Accounts>()
                .in_order()
                .map(|account| account.issuer.clone())
                .collect()
        };
        assert_eq!(issuers(&leader), ["le", "zs"]);
        assert_eq!(
            issuers(&learned),
            issuers(&leader),
            "the snapshot carried every account"
        );
        let members = |state: &virtax_cluster::state::State| -> Vec<virtax_cluster::proto::Member> {
            state
                .table::<virtax_cluster::state::Members>()
                .in_order()
                .cloned()
                .collect()
        };
        assert_eq!(members(&leader).len(), 2);
        assert_eq!(
            members(&learned),
            members(&leader),
            "the snapshot carried every member, in join order"
        );
        let points = |state: &virtax_cluster::state::State| {
            (
                state.table::<virtax_cluster::state::Points>().len(),
                state.table::<virtax_cluster::state::PointsTaken>().len(),
            )
        };
        assert_eq!(points(&leader), (1, 1));
        assert_eq!(
            points(&learned),
            points(&leader),
            "the snapshot carried the point and what was taken of it"
        );
        assert!(
            *learned == *leader,
            "the learner holds the leader's state whole"
        );
        again.stop.cancel();
        control.stop.cancel();
    })
    .await
    .expect("the test finishes within two minutes");
}
