//! What a machine's waiting says when the storage server tells that one of
//! its disks waits for room on this worker's own disk, and that builds on
//! either side of the telling's new fields act as before.

use prost::Message as _;

use super::*;
use crate::cluster::Local;
use crate::state::State;
use crate::waiting::{Source, reason};

/// The telling as a storage server of a build before the disk's fields has
/// it, and as a worker of that build reads it.
#[derive(Clone, PartialEq, prost::Message)]
struct TellWaitingBefore {
    #[prost(string, repeated, tag = "1")]
    volumes: Vec<String>,
}

fn machine(volume: &str) -> crate::state::Machine {
    crate::state::Machine {
        interrupt_controller: crate::state::InterruptController::GicV3,
        most: None,
        shape: crate::state::Shape {
            cpus: 1,
            memory: 1 << 20,
            boot: "root".into(),
            nets: Vec::new(),
        },
        boot: crate::state::Boot::Kernel {
            kernel: "/kernel".into(),
            command_line: String::new(),
            assets: None,
        },
        disks: vec![crate::state::Disk {
            name: "root".into(),
            volume: VolumeName::from(volume),
        }],
        on: Some(NodeName::from("w-1")),
        phase: crate::state::Phase::Stopped,
        wanted: crate::state::Phase::Running,
        from: None,
        regions: Vec::new(),
        moving: None,
        gently: None,
        held_still_at_most: None,
        ended: None,
        arriving: None,
        begin: None,
    }
}

/// A worker w-1 with a machine of each id on it, writing a disk of the same
/// name.
fn worker(ids: &[&str], directory: &tempfile::TempDir) -> Local {
    let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
    Local::open(
        "w-1".into(),
        directory.path().join("record.json"),
        move || {
            let mut state = State::new(64 << 20, Vec::new());
            for id in &ids {
                state
                    .machines
                    .insert(MachineId::from(id.as_str()), machine(&format!("dsk_{id}")));
            }
            state
        },
    )
    .unwrap()
}

async fn tell(cluster: &Local, waiting: wire::TellWaiting) {
    heard_for_test(
        cluster,
        &Hearing::default(),
        wire::told::Told::Waiting(waiting),
    )
    .await;
}

#[tokio::test]
async fn a_disk_that_waits_for_the_workers_own_disk_says_so_before_init_and_stops_when_it_goes_on()
{
    let directory = tempfile::tempdir().unwrap();
    let id = MachineId::from("mch_short_here");
    let cluster = worker(&["mch_short_here"], &directory);
    crate::waiting::says(
        &id,
        Source::Begin,
        "init in the machine has not begun its command after 9 tries in 120 s; the worker keeps asking: init did not answer within 20s",
    );
    tell(
        &cluster,
        wire::TellWaiting {
            volumes: Vec::new(),
            disk: vec!["dsk_mch_short_here".into()],
            free: 13258 << 20,
            reserve: 20 << 30,
            placeless: Vec::new(),
        },
    )
    .await;
    assert_eq!(
        crate::waiting::told(&id)
            .last()
            .cloned()
            .flatten()
            .as_deref(),
        Some(
            "its disk waits for room on the worker w-1's own disk, which has 12.9 GiB free, under the 20 GiB it keeps for itself; init in the machine has not begun its command after 9 tries in 120 s; the worker keeps asking: init did not answer within 20s"
        )
    );
    assert_eq!(reason(&id, Source::PoolRoom), None);
    tell(&cluster, wire::TellWaiting::default()).await;
    assert_eq!(reason(&id, Source::DiskRoom), None);
    crate::waiting::over(&id, Source::Begin);
    assert_eq!(crate::waiting::told(&id).last(), Some(&None));
}

#[tokio::test]
async fn a_storage_server_of_the_build_before_tells_the_pool_alone_and_the_worker_says_what_it_said()
 {
    let directory = tempfile::tempdir().unwrap();
    let id = MachineId::from("mch_older_server");
    let cluster = worker(&["mch_older_server"], &directory);
    let before = TellWaitingBefore {
        volumes: vec!["dsk_mch_older_server".into()],
    }
    .encode_to_vec();
    tell(
        &cluster,
        wire::TellWaiting::decode(before.as_slice()).unwrap(),
    )
    .await;
    assert_eq!(
        reason(&id, Source::PoolRoom).as_deref(),
        Some("its disk waits for room in the pool to be freed")
    );
    assert_eq!(reason(&id, Source::DiskRoom), None);
    tell(&cluster, wire::TellWaiting::default()).await;
    assert_eq!(reason(&id, Source::PoolRoom), None);
}

#[test]
fn a_worker_of_the_build_before_reads_the_pool_alone_from_the_new_telling() {
    let new = wire::TellWaiting {
        volumes: vec!["dsk_pool".into()],
        disk: vec!["dsk_here".into()],
        free: 13258 << 20,
        reserve: 20 << 30,
        placeless: vec!["dsk_pool".into()],
    };
    assert_eq!(
        TellWaitingBefore::decode(new.encode_to_vec().as_slice()).unwrap(),
        TellWaitingBefore {
            volumes: vec!["dsk_pool".into()],
        },
        "a disk that waits for this worker's own disk is not read as one that waits for the pool"
    );
    let only_here = wire::TellWaiting {
        volumes: Vec::new(),
        ..new
    };
    assert_eq!(
        TellWaitingBefore::decode(only_here.encode_to_vec().as_slice()).unwrap(),
        TellWaitingBefore::default(),
        "it hears that nothing waits, as it hears today"
    );
}

/// A disk that waits for room in the pool says what the pool has free for
/// its worker (the pieces it was handed and those the cluster has still to
/// hand out) and what is kept for new disks, points and memory, in GiB to a
/// tenth; a cluster that cannot say its room says as before.
#[tokio::test]
async fn a_disk_that_waits_for_room_in_the_pool_says_what_is_free_for_its_worker_with_pieces_not_handed_yet_and_what_it_keeps()
 {
    let directory = tempfile::tempdir().unwrap();
    let id = MachineId::from("mch_short_pool");
    let cluster = worker(&["mch_short_pool"], &directory);
    let segment = cluster.state().segment;
    cluster.say_pool_room(Some(((3 << 30) / segment + 2, (16 << 30) / segment)));
    let waiting = wire::TellWaiting {
        volumes: vec!["dsk_mch_short_pool".into()],
        ..Default::default()
    };
    tell(&cluster, waiting.clone()).await;
    let free = super::in_gib(((3 << 30) / segment + 2) * segment);
    assert_eq!(
        reason(&id, Source::PoolRoom),
        Some(format!(
            "its disk waits for room in the pool, which has {free} free for the worker w-1, under the 16 GiB it keeps for new disks, points and memory"
        ))
    );
    cluster.say_pool_room(None);
    tell(&cluster, waiting).await;
    assert_eq!(
        reason(&id, Source::PoolRoom).as_deref(),
        Some("its disk waits for room in the pool to be freed")
    );
    tell(&cluster, wire::TellWaiting::default()).await;
    assert_eq!(reason(&id, Source::PoolRoom), None);
}

/// A disk whose write waits for the place of the segment it begins, at a
/// pool that lends nothing, says so in those words, whatever the pool has
/// free; once it waits for room as before, it says the pool's room; and a
/// worker of the build before reads it as a disk that waits for the pool.
#[tokio::test]
async fn a_disk_that_waits_for_a_place_at_a_pool_that_lends_nothing_says_so_plainly() {
    let directory = tempfile::tempdir().unwrap();
    let id = MachineId::from("mch_placeless");
    let cluster = worker(&["mch_placeless"], &directory);
    let segment = cluster.state().segment;
    cluster.say_pool_room(Some(((3 << 30) / segment, (16 << 30) / segment)));
    let placeless = wire::TellWaiting {
        volumes: vec!["dsk_mch_placeless".into()],
        placeless: vec!["dsk_mch_placeless".into()],
        ..Default::default()
    };
    tell(&cluster, placeless.clone()).await;
    assert_eq!(
        reason(&id, Source::PoolRoom).as_deref(),
        Some("its disk waits for the place of the segment it begins: the pool lends nothing")
    );
    tell(
        &cluster,
        wire::TellWaiting {
            placeless: Vec::new(),
            ..placeless.clone()
        },
    )
    .await;
    assert_eq!(
        reason(&id, Source::PoolRoom),
        Some(String::from(
            "its disk waits for room in the pool, which has 3 GiB free for the worker w-1, under the 16 GiB it keeps for new disks, points and memory"
        ))
    );
    assert_eq!(
        TellWaitingBefore::decode(placeless.encode_to_vec().as_slice()).unwrap(),
        TellWaitingBefore {
            volumes: vec!["dsk_mch_placeless".into()],
        },
        "the build before hears a disk that waits for the pool"
    );
    tell(&cluster, wire::TellWaiting::default()).await;
    assert_eq!(reason(&id, Source::PoolRoom), None);
}
