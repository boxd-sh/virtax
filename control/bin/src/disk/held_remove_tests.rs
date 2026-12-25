//! The disk service of a control node refuses to remove a disk a worker
//! still holds for the machine it was unplugged from, as the request comes
//! in, and removes it once that worker has let it go.

use virtax_cluster::proto::{self, change::Change, reported::Reported};
use virtax_control_api::disk::RemoveRequest;
use virtax_control_api::disk::disk_server::Disk as _;
use virtax_machine::proto as model;

/// A control node of its own, alone in its cluster.
async fn control_node(keep: &std::path::Path) -> std::sync::Arc<virtax_cluster::Cluster> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let [_, b, c, _] = virtax_program::testing::loopback().octets();
    let address = std::net::Ipv4Addr::new(127, b, c, 1);
    let common: virtax_cluster::Common = toml::from_str(&format!(
        "controls = [{{ name = \"ctl-0\", at = \"{address}\" }}]\nkek = \"kek\"\nnode_key = \"node\""
    ))
    .expect("the configuration reads");
    std::sync::Arc::new(
        virtax_cluster::Cluster::start(
            virtax_cluster::Node::Control(common.controls[0].clone()),
            common,
            &keep.join("ctl-0"),
        )
        .await
        .expect("the node starts"),
    )
}

fn reported(reported: Reported) -> Change {
    Change::Reported(proto::Reported {
        reported: Some(reported),
        ..Default::default()
    })
}

fn disk(id: &str) -> [Change; 2] {
    [
        Change::CreateDisk(proto::CreateDisk {
            id: String::from(id),
            size: 1 << 30,
            live: format!("{id}_live"),
            base: format!("{id}_base"),
            ..Default::default()
        }),
        reported(Reported::Ready(proto::ReadyDisk {
            disk: String::from(id),
            ..Default::default()
        })),
    ]
}

/// A worker w1, and a machine on it running over dsk_1 with dsk_2 plugged
/// in as `data` and then unplugged: w1 has not said it let dsk_2 go.
fn unplugged_and_held() -> Vec<Change> {
    let mut changes = vec![
        Change::Join(proto::JoinNode {
            name: String::from("w1"),
            at: String::from("10.0.0.1"),
            kind: proto::NodeKind::Worker as i32,
            applies: Some(virtax_cluster::APPLIES),
            has: Some(model::Has {
                architecture: model::Architecture::X8664 as i32,
                interrupt_controllers: Vec::new(),
            }),
        }),
        Change::CreateNetwork(proto::CreateNetwork {
            id: String::from("net_1"),
            ..Default::default()
        }),
    ];
    changes.extend(disk("dsk_1"));
    changes.extend(disk("dsk_2"));
    changes.extend([
        Change::CreateMachine(proto::CreateMachine {
            id: String::from("mch_1"),
            start: Some(model::Start {
                from: Some(model::start::From::Efi(model::FromEfi {
                    disk: String::from("dsk_1"),
                    size: Some(model::Size {
                        cpus: 2,
                        memory: 1 << 30,
                        most: None,
                    }),
                    ..Default::default()
                })),
            }),
            devices: vec![proto::NewDevice {
                kind: Some(proto::new_device::Kind::Net(proto::NewNet {
                    name: String::from("eth0"),
                    network: String::from("net_1"),
                    address: String::from("10.1.0.2"),
                    ..Default::default()
                })),
            }],
            on: String::from("w1"),
            ..Default::default()
        }),
        reported(Reported::Transition(proto::Transition {
            machine: String::from("mch_1"),
            to: model::Phase::Running as i32,
            on: String::from("w1"),
        })),
        Change::PlugDevice(proto::PlugDevice {
            machine: String::from("mch_1"),
            device: Some(proto::NewDevice {
                kind: Some(proto::new_device::Kind::Block(model::BlockDevice {
                    name: String::from("data"),
                    disk: String::from("dsk_2"),
                    mount_at: None,
                })),
            }),
        }),
        Change::UnplugDevice(proto::UnplugDevice {
            machine: String::from("mch_1"),
            name: String::from("data"),
        }),
    ]);
    changes
}

async fn agreed(cluster: &virtax_cluster::Cluster, change: Change) {
    let change = proto::Change {
        change: Some(change),
    };
    loop {
        match cluster.proposer().propose(change.clone()).await {
            Ok((_, Some(virtax_cluster::apply::Outcome::Done(_)))) => break,
            Ok((_, outcome)) => panic!("the change is applied: {outcome:?}"),
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disk_a_worker_still_holds_is_not_removed_until_it_lets_it_go() {
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let keep = tempfile::tempdir().expect("a directory");
        let cluster = control_node(keep.path()).await;
        for change in unplugged_and_held() {
            agreed(&cluster, change).await;
        }
        let api = crate::api::Api::new(std::sync::Arc::clone(&cluster));
        let remove = || {
            api.remove(tonic::Request::new(RemoveRequest {
                disk: String::from("dsk_2"),
                ..Default::default()
            }))
        };
        let refused = remove().await.expect_err("refused while w1 holds it");
        let told =
            crate::failure::detail_of::<model::DiskNotLetGo>(&refused).expect("a DiskNotLetGo");
        assert_eq!((told.disk.as_str(), told.worker.as_str()), ("dsk_2", "w1"));
        assert!(
            cluster
                .repository()
                .agreed()
                .1
                .table::<virtax_cluster::state::Disks>()
                .get(&String::from("dsk_2"))
                .is_some(),
            "the disk stays"
        );
        agreed(
            &cluster,
            reported(Reported::Dropped(proto::reported::Dropped {
                node: String::from("w1"),
                volumes: vec![String::from("dsk_2")],
            })),
        )
        .await;
        remove().await.expect("removed once w1 let it go");
        cluster.stop().await;
    })
    .await
    .expect("within a minute");
}
