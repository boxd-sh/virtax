#![allow(deprecated, reason = "tests build and read agreed states whole")]
use super::pool::seen;
use virtax_cluster::proto::{PoolStretch, Segment, WorkerPool, segment};
use virtax_cluster::state::{Pool, PoolSize, PoolSizes, Pools, State};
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
    let _ = state.put::<PoolSizes>(PoolSize::new(String::from("storage-1"), 1024 * GIB));
    let _ = state.put::<PoolSizes>(PoolSize::new(String::from("storage-2"), 2048 * GIB));
    let _ = state.put::<Pools>(Pool::new(
        String::from("worker-0"),
        WorkerPool {
            stretches: vec![stretch("storage-2", 0, 128 * GIB)],
            segment: SEGMENT,
        },
    ));
    let _ = state.put::<Pools>(Pool::new(
        String::from("worker-1"),
        WorkerPool {
            stretches: vec![
                stretch("storage-1", 0, 64 * GIB),
                stretch("storage-2", 128 * GIB, 192 * GIB),
            ],
            segment: SEGMENT,
        },
    ));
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
    state.list_places_anew(places);
    let answer = seen(&state);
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
fn a_small_pool_keeps_at_least_64_gib_but_never_more_than_a_quarter() {
    let mut state = State::default();
    let _ = state.put::<PoolSizes>(PoolSize::new(String::from("storage-1"), 512 * GIB));
    assert_eq!(seen(&state).reserve, 64 * GIB);
    let _ = state.put::<PoolSizes>(PoolSize::new(String::from("storage-1"), 100 * GIB));
    assert_eq!(seen(&state).reserve, 25 * GIB);
    assert_eq!(seen(&State::default()).reserve, 0);
    assert!(seen(&State::default()).volumes.is_empty());
}

#[test]
fn a_worker_whose_record_does_not_say_its_segment_size_is_counted_in_the_engine_s() {
    let mut state = State::default();
    let _ = state.put::<PoolSizes>(PoolSize::new(String::from("storage-1"), 1024 * GIB));
    let _ = state.put::<Pools>(Pool::new(
        String::from("worker-0"),
        WorkerPool {
            stretches: vec![stretch("storage-1", 0, 64 * GIB)],
            segment: 0,
        },
    ));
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
    state.list_places_anew(places);
    let answer = seen(&state);
    assert_eq!(answer.volumes[0].used, 2 * SEGMENT, "not 0 B");
    assert_eq!(answer.volumes[0].by[0].used, 2 * SEGMENT);
    assert_eq!(
        virtax_cluster::apply::pool_of(&state, "worker-0"),
        Some((64 * GIB, 64 * GIB - 2 * SEGMENT)),
        "the node's pool free counts the same"
    );
}

#[test]
fn the_pool_s_answer_reads_the_places_used_in_handed_stretches_and_walks_no_place() {
    let mut walks = Vec::new();
    for many in [100_u64, 10_000] {
        let mut held = State::default();
        let _ = held.put::<PoolSizes>(PoolSize::new(String::from("storage-1"), 1 << 50));
        let _ = held.put::<Pools>(Pool::new(
            String::from("worker-0"),
            WorkerPool {
                stretches: vec![stretch("storage-1", 0, 64 * GIB)],
                segment: SEGMENT,
            },
        ));
        let sealed = || segment::Use::Sealed(segment::Sealed { layer: None });
        let places = (0..many).map(|n| {
            segment(
                "storage-1",
                n * SEGMENT,
                match n % 4 {
                    0 => sealed(),
                    _ => segment::Use::Free(segment::Free {}),
                },
            )
        });
        held.list_places_anew(places);
        let mut answer = None;
        let cost = virtax_cluster::state::cost_of(|| answer = Some(seen(&held)));
        let answer = answer.expect("answered");
        let used_in_stretch = many.min(1024).div_ceil(4);
        assert_eq!(answer.volumes[0].by[0].used, used_in_stretch * SEGMENT);
        assert_eq!(answer.volumes[0].used, many.div_ceil(4) * SEGMENT);
        assert!(
            cost.fits(used_in_stretch + 10, WALKED.len() as u64),
            "{many} places: the answer reads the used places of the handed stretch, and walks only {WALKED:?}: {cost:?}"
        );
        walks.push(cost.walks);
    }
    assert_eq!(
        walks[0], walks[1],
        "no place is walked: as many walks at 100 places as at 10,000"
    );
}

/// What the pool's answer walks whole, each once: none of them a place.
const WALKED: [&str; 3] = ["the pool sizes", "the pools", "the volumes"];

#[test]
fn the_pool_is_answered_from_the_tables_of_the_state_the_handler_is_given() {
    let mut state = State::default();
    let _ = state.put::<PoolSizes>(PoolSize::new(String::from("storage-1"), 1024 * GIB));
    let _ = state.put::<Pools>(Pool::new(
        String::from("worker-0"),
        WorkerPool {
            stretches: vec![stretch("storage-1", 0, 64 * GIB)],
            segment: SEGMENT,
        },
    ));
    let answer = super::pool::answer(&crate::api::lagging::Lagging::level(state));
    let volume = &answer.volumes[0];
    assert_eq!(
        (volume.volume.as_str(), volume.size, volume.handed),
        ("storage-1", 1024 * GIB, 64 * GIB),
        "the size and what is handed come from the pool's tables"
    );
    assert_eq!(volume.by[0].node, "worker-0");
}

#[test]
fn a_place_in_stretches_handed_to_two_workers_is_counted_to_the_first_by_name() {
    let mut state = State::default();
    let _ = state.put::<PoolSizes>(PoolSize::new(String::from("storage-1"), 1024 * GIB));
    for (node, size) in [("worker-b", 2 * SEGMENT), ("worker-a", SEGMENT)] {
        let _ = state.put::<Pools>(Pool::new(
            String::from(node),
            WorkerPool {
                stretches: vec![stretch("storage-1", 0, 64 * GIB)],
                segment: size,
            },
        ));
    }
    state.list_places_anew(vec![segment(
        "storage-1",
        0,
        segment::Use::Sealed(segment::Sealed { layer: None }),
    )]);
    let answer = seen(&state);
    let by: Vec<(String, u64)> = answer.volumes[0]
        .by
        .iter()
        .map(|to| (to.node.clone(), to.used))
        .collect();
    assert_eq!(
        by,
        [
            (String::from("worker-a"), SEGMENT),
            (String::from("worker-b"), 0)
        ]
    );
    assert_eq!(answer.volumes[0].used, SEGMENT);
}
