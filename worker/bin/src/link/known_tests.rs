use super::*;
use crate::cluster::Local;
use crate::state::{Boot, Kept, MemoryLayer, Point, Shape, State, Volume};

fn point(of: &str, kept_in_pool: bool) -> Point {
    Point {
        of: MachineId::from(of),
        kept: Kept::ForCallers,
        shape: Shape {
            cpus: 1,
            memory: 64 << 20,
            boot: "root".into(),
            nets: Vec::new(),
        },
        boot: Boot::Firmware {
            firmware: "/firmware.fd".into(),
        },
        taken: None,
        kept_in_pool,
        segments: Vec::new(),
        disks: Vec::new(),
        ready: false,
        failed: false,
    }
}

fn told(told: wire::told::Told) -> wire::talk_answer::Said {
    wire::talk_answer::Said::Told(wire::Told { told: Some(told) })
}

/// What a storage server tells again on a new link that the cluster's state
/// shows already is not reported again, however much of it there is, so
/// that no disk's writes wait behind a replay of what the cluster knows;
/// what the state does not show is reported, for the cluster to apply.
#[tokio::test]
async fn what_the_cluster_shows_already_is_not_reported_again_when_it_is_told_again() {
    crate::probe_log();
    let directory = tempfile::tempdir().unwrap();
    let heard = Arc::new(Hearing::default());
    let cluster = Local::open(
        "worker-0".into(),
        directory.path().join("record.json"),
        || State::new(64 << 20, Vec::new()),
    )
    .unwrap();
    cluster
        .change(|state| {
            for at in 0..100 {
                state.points.insert(
                    PointId::from(format!("kept-{at}").as_str()),
                    point("m", true),
                );
                state.memory.insert(
                    MemoryLayerName::from(format!("whole-{at}").as_str()),
                    MemoryLayer {
                        size: 4096,
                        segments: Vec::new(),
                        whole: true,
                        here: ["worker-0".into()].into(),
                    },
                );
            }
            state.points.insert(PointId::from("new"), point("m", false));
            state.volumes.insert(
                VolumeName::from("dsk_a"),
                Volume {
                    size: 64 << 20,
                    frozen: vec!["dsk_a.1".into()],
                    live: Some("dsk_a.2".into()),
                    open: Some("worker-0".into()),
                    held: None,
                    left: None,
                },
            );
        })
        .unwrap();
    for at in 0..100 {
        hear(
            &cluster,
            &heard,
            told(wire::told::Told::Kept(wire::TellKept {
                point: format!("kept-{at}"),
                of: None,
            })),
        )
        .await;
        let layer = || {
            Some(wire::AnyLayer {
                kind: Some(wire::any_layer::Kind::Memory(format!("whole-{at}"))),
            })
        };
        hear(
            &cluster,
            &heard,
            told(wire::told::Told::Whole(wire::TellWhole {
                layer: layer(),
                of: None,
            })),
        )
        .await;
        hear(
            &cluster,
            &heard,
            told(wire::told::Told::Here(wire::TellHere {
                layer: format!("whole-{at}"),
            })),
        )
        .await;
    }
    hear(
        &cluster,
        &heard,
        told(wire::told::Told::Frozen(wire::TellFrozen {
            volume: "dsk_a".into(),
            live: "dsk_a.2".into(),
        })),
    )
    .await;
    hear(
        &cluster,
        &heard,
        told(wire::told::Told::Kept(wire::TellKept {
            point: "new".into(),
            of: None,
        })),
    )
    .await;
    assert_eq!(
        cluster.registered(),
        vec![Change::Kept {
            point: PointId::from("new"),
            of: None,
        }],
        "only what the state does not show is reported"
    );
    assert_eq!(
        heard.read(|heard| heard.kept.len()),
        101,
        "though this worker hears every point kept"
    );
}
