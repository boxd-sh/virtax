#![allow(deprecated, reason = "tests build and read agreed states whole")]
use super::pool::seen;
use virtax_cluster::proto::{PoolStretch, Segment, State, WorkerPool, segment};
use virtax_control_api::cluster::PoolHandedTo;

const GIB: u64 = 1 << 30;
const SEGMENT: u64 = 64 << 20;

fn stretch(pool: &str, from: u64, to: u64) -> PoolStretch {
    PoolStretch {
        pool: String::from(pool),
        from,
        to,
    }
}

fn segment(on: &str, at: u64, r#use: segment::Use) -> Segment {
    Segment {
        on: String::from(on),
        at,
        r#use: Some(r#use),
    }
}

#[test]
fn each_volume_says_its_size_what_is_used_and_handed_and_to_which_worker() {
    let mut state = State::default();
    state
        .pool_sizes
        .insert(String::from("storage-1"), 1024 * GIB);
    state
        .pool_sizes
        .insert(String::from("storage-2"), 2048 * GIB);
    state.pools.insert(
        String::from("worker-0"),
        WorkerPool {
            stretches: vec![stretch("storage-2", 0, 128 * GIB)],
            segment: SEGMENT,
        },
    );
    state.pools.insert(
        String::from("worker-1"),
        WorkerPool {
            stretches: vec![
                stretch("storage-1", 0, 64 * GIB),
                stretch("storage-2", 128 * GIB, 192 * GIB),
            ],
            segment: SEGMENT,
        },
    );
    let held = || {
        segment::Use::Held(segment::Held {
            by: String::from("worker-0"),
            layer: None,
            ..Default::default()
        })
    };
    let sealed = || segment::Use::Sealed(segment::Sealed { layer: None });
    let places = vec![
        segment("storage-2", 0, held()),
        segment("storage-2", SEGMENT, sealed()),
        segment(
            "storage-2",
            2 * SEGMENT,
            segment::Use::Free(segment::Free {}),
        ),
        segment("storage-2", 128 * GIB, sealed()),
        segment("storage-1", 0, sealed()),
    ];
    let answer = seen(&virtax_cluster::state::State::from_ordered(
        state.clone(),
        places,
    ));
    let names: Vec<&str> = answer
        .volumes
        .iter()
        .map(|volume| volume.volume.as_str())
        .collect();
    assert_eq!(names, ["storage-1", "storage-2"]);
    let two = &answer.volumes[1];
    assert_eq!(two.size, 2048 * GIB);
    assert_eq!(two.handed, 192 * GIB);
    assert_eq!(two.used, 3 * SEGMENT, "free segments are not used");
    assert_eq!(
        two.by,
        [
            PoolHandedTo {
                node: String::from("worker-0"),
                handed: 128 * GIB,
                used: 2 * SEGMENT,
            },
            PoolHandedTo {
                node: String::from("worker-1"),
                handed: 64 * GIB,
                used: SEGMENT,
            },
        ]
    );
    let one = &answer.volumes[0];
    assert_eq!(
        (one.size, one.handed, one.used),
        (1024 * GIB, 64 * GIB, SEGMENT)
    );
    assert_eq!(
        answer.reserve,
        3072 * GIB / 20,
        "a twentieth of the pool is kept for what is new"
    );
}

#[test]
fn a_small_pool_keeps_at_least_64_gib_but_never_more_than_half() {
    let mut state = State::default();
    state
        .pool_sizes
        .insert(String::from("storage-1"), 512 * GIB);
    assert_eq!(seen(&state.clone().into()).reserve, 64 * GIB);
    state
        .pool_sizes
        .insert(String::from("storage-1"), 100 * GIB);
    assert_eq!(seen(&state.clone().into()).reserve, 50 * GIB);
    assert_eq!(seen(&State::default().into()).reserve, 0);
    assert!(seen(&State::default().into()).volumes.is_empty());
}

#[test]
fn a_worker_whose_record_does_not_say_its_segment_size_is_counted_in_the_engine_s() {
    let mut state = State::default();
    state
        .pool_sizes
        .insert(String::from("storage-1"), 1024 * GIB);
    state.pools.insert(
        String::from("worker-0"),
        WorkerPool {
            stretches: vec![stretch("storage-1", 0, 64 * GIB)],
            segment: 0,
        },
    );
    let places = vec![
        segment(
            "storage-1",
            0,
            segment::Use::Sealed(segment::Sealed { layer: None }),
        ),
        segment(
            "storage-1",
            SEGMENT,
            segment::Use::Sealed(segment::Sealed { layer: None }),
        ),
    ];
    let held = virtax_cluster::state::State::from_ordered(state, places);
    let answer = seen(&held);
    assert_eq!(answer.volumes[0].used, 2 * SEGMENT, "not 0 B");
    assert_eq!(answer.volumes[0].by[0].used, 2 * SEGMENT);
    assert_eq!(
        virtax_cluster::apply::pool_of(&held, "worker-0"),
        Some((64 * GIB, 64 * GIB - 2 * SEGMENT)),
        "the node's pool free counts the same"
    );
}
