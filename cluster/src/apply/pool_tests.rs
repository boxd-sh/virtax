#![allow(deprecated, reason = "tests build and read agreed states whole")]
use super::*;

const MIB: u64 = 1 << 20;

fn segment(on: &str, at: u64, used: Option<proto::segment::Use>) -> proto::Segment {
    proto::Segment {
        on: String::from(on),
        at,
        r#use: used,
    }
}

#[test]
fn a_worker_s_pool_is_its_stretches_and_its_free_part_what_no_layer_holds() {
    let pool = proto::WorkerPool {
        stretches: vec![proto::PoolStretch {
            pool: String::from("pool-a"),
            from: 0,
            to: 1024 * MIB,
        }],
        segment: 64 * MIB,
    };
    let held = proto::segment::Use::Held(Default::default());
    let sealed = proto::segment::Use::Sealed(Default::default());
    let free = proto::segment::Use::Free(Default::default());
    let state = State::from_ordered(
        proto::State {
            pools: [(String::from("w1"), pool)].into(),
            ..Default::default()
        },
        vec![
            segment("pool-a", 0, Some(held)),
            segment("pool-a", 64 * MIB, Some(sealed.clone())),
            segment("pool-a", 128 * MIB, Some(free)),
            segment("pool-a", 2048 * MIB, Some(sealed.clone())),
            segment("pool-b", 0, Some(sealed)),
        ],
    );
    assert_eq!(pool_of(&state, "w1"), Some((1024 * MIB, 896 * MIB)));
    assert_eq!(
        pool_of(&state, "w2"),
        None,
        "a worker that has not said its pool"
    );
}
