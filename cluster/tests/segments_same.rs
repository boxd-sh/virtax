//! Long generated logs of the changes that read and write the pool's places
//! (grants with more places and places granted twice, wholes and kept states
//! with and without their places, freezes, give-backs, what a worker's
//! storage keeps, memory regions and points taken, copies, captures, stops,
//! hibernations, moves, switches and moves brought back, removals of disks,
//! points and machines, drops, and workers leaving), applied by this build,
//! must leave after every change the same state, encoded, and the same
//! outcome, as the build before; and no change moves or takes out a place
//! listed before it the pool's places were read and written
//! through one interface (26b9a037).
//!
//! This build applies each log to one state kept across the whole log, as a
//! node keeps it, never one made again from a bare state for each change.
//!
//! What each log came to there is a chain of SHA-256 digests over each
//! change's outcome and the state it left, encoded: equal chains are equal
//! states after every change. The digests were made by 26b9a037's build with
//! the `apply_log` example of this build (it computes the chain the same way)
//! over the logs this test writes when VIRTAX_WRITE_SEGMENTS_LOGS names a
//! directory:
//!
//! VIRTAX_WRITE_SEGMENTS_LOGS=/tmp/logs cargo test -p virtax-cluster --test segments_same
//! cargo run -p virtax-cluster --example apply_log -- /tmp/logs/seed-N.log RULES STATE OUTCOMES CHAIN
//!
//! The chains cover the parts of the state that hold no map, after every
//! change; two logs are also compared whole at their end.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use prost::Message;
use sha2::{Digest, Sha256};
use virtax_cluster::apply::{Outcome, apply_to};
use virtax_cluster::proto::{self, Change, change::Change as C, reported::Reported};
use virtax_cluster::state::State;
use virtax_machine::proto as model;

#[path = "segments/generated.rs"]
mod generated;

use generated::generated;

/// The chain of digests over what each change of `changes` came to at
/// `rules`, and the state it left, encoded, as `apply_log` makes it.
fn chained(rules: u32, changes: &[Change]) -> (String, usize) {
    let mut state = State::from(proto::State {
        rules,
        ..Default::default()
    });
    let mut chain = [0u8; 32];
    let mut done = 0;
    let mut places: Vec<(String, u64)> = Vec::new();
    for change in changes {
        let line = match apply_to(&mut state, change.clone()) {
            Outcome::Done(_) => {
                done += 1;
                String::from("done")
            }
            Outcome::Refused(refusal) => refusal.detail_type,
        };
        let now: Vec<(String, u64)> = state
            .segments()
            .iter()
            .map(|segment| (segment.on.clone(), segment.at))
            .collect();
        assert!(
            now.starts_with(&places),
            "a change moved or took out a place listed before it"
        );
        places = now;
        let mut next = Sha256::new();
        next.update(chain);
        next.update(line.as_bytes());
        next.update(without_maps(&state).encode_to_vec());
        chain = next.finalize().into();
    }
    (
        chain.iter().map(|byte| format!("{byte:02x}")).collect(),
        done,
    )
}

/// The parts of `state` that hold no map, as a state of their own, as
/// `apply_log` digests them: a map is encoded in no set order.
fn without_maps(state: &State) -> proto::State {
    proto::State {
        segments: state.segments().iter().cloned().collect(),
        layers: state.layers.clone(),
        volumes: state.volumes.clone(),
        taken: state.taken.clone(),
        regions: state.regions.clone(),
        ..Default::default()
    }
}

const STEPS: usize = 1_200;

const SEEDS: [u64; 8] = [1, 2, 3, 4, 5, 6, 7, 8];

/// For each seed, the chains 26b9a037 came to at the third and the fourth
/// rules.
const BEFORE: [(u64, &str, &str); 8] = [
    (
        1,
        "c7ef6c51a9301ea671888ae75ea49147d3bc84ed40a27a9b76cd936059bc1f04",
        "7c344c40400b23494fec9068dfeddf876a34c07607d3432451f921d58a409dec",
    ),
    (
        2,
        "6054e86078a34af11ec94de9b96f08fe061ad92eab8907d8754bb75a665b7cc8",
        "3b97f4d29a023084b127cc1eafb462327bd1a6f993c9593cc8b85680bef2f652",
    ),
    (
        3,
        "bfc5e3ccb099008bf1f48d7f43cf9b829751fec2ac47aef26981d3de7b494865",
        "4934fb3e0f5fdc7f1ab9b334adc3e0b23c0658794c11f57a61910226a39ebc52",
    ),
    (
        4,
        "7c935ef932b96d692b05b20e0151bd1c8a978c97a00be2c4e143e1c2cbb7f225",
        "ca7977767e337339cd0962115dece165dc1ea7f093b45a4b8771e25569a6bc03",
    ),
    (
        5,
        "248a33c5108c676fb6a19de79927b0fe1f486d13142fbe09509b7191f3553d45",
        "07386d372ae953fd7b2ef344047754667d63f5da4173b435ded80b34e5db48e8",
    ),
    (
        6,
        "11452cef453f30245a31d2cfb662c1cb3546790fdc66619dd49e18b2541211b9",
        "25d9e7b1b84815f4f7963aca33f5c8ca8dcfd0c1eb337e2eff1397fc579d26cd",
    ),
    (
        7,
        "8e712a3f1361632cc716901eda7ba0ec10f69e6edc13ffef57e9a7bcc16b402d",
        "e23780738f09b440b508fbeb3c8d79247db95377a0ffef750fad30c380606f80",
    ),
    (
        8,
        "ebd92bf146df8ef4939cf0bcd9e794aaa474396dbf108bfb8e448a7f6a998f88",
        "5b883949f35a12e539e290f6b4dae88953dfa22cacb2c417522a5aa63e0318d5",
    ),
];

#[test]
fn every_change_of_long_generated_logs_leaves_the_state_the_build_before_left() {
    if let Some(directory) = std::env::var_os("VIRTAX_WRITE_SEGMENTS_LOGS") {
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).expect("a directory for the logs");
        for seed in SEEDS {
            let log: Vec<u8> = generated(seed, STEPS)
                .iter()
                .flat_map(Message::encode_length_delimited_to_vec)
                .collect();
            std::fs::write(directory.join(format!("seed-{seed}.log")), log).expect("written");
        }
    }
    assert_eq!(
        BEFORE.iter().map(|(seed, _, _)| *seed).collect::<Vec<_>>(),
        SEEDS.to_vec(),
        "every seed has its chains"
    );
    for (seed, third, fourth) in BEFORE {
        let changes = generated(seed, STEPS);
        for (rules, before) in [(3, third), (4, fourth)] {
            let (chain, done) = chained(rules, &changes);
            assert!(
                done * 4 > changes.len(),
                "seed {seed}, rules {rules}: {done} of {} changes went through",
                changes.len()
            );
            assert_eq!(chain, before, "seed {seed}, rules {rules}");
        }
    }
}

/// The state a log leaves at `rules` after all of it, by this build.
fn left(rules: u32, changes: &[Change]) -> proto::State {
    let mut state = State::from(proto::State {
        rules,
        ..Default::default()
    });
    for change in changes {
        apply_to(&mut state, change.clone());
    }
    state.into_proto()
}

fn fixture(name: &str) -> proto::State {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("segments-same")
        .join(name);
    proto::State::decode(std::fs::read(path).expect("the fixture").as_slice()).expect("a state")
}

/// Whole, maps and all, two logs end where they ended at 26b9a037: its
/// `apply_log` example wrote the fixtures.
#[test]
fn two_generated_logs_end_in_the_whole_state_the_build_before_left() {
    assert!(left(4, &generated(1, STEPS)) == fixture("seed-1.fourth"));
    assert!(left(3, &generated(2, STEPS)) == fixture("seed-2.third"));
}

/// From a state apply never makes itself (places listed twice, places held
/// by a worker that is not a member), every change collects as going through
/// every place would, and what is worked out beside the places stays what
/// they give: checked after every change.
#[test]
fn logs_from_a_seeded_state_collect_as_going_through_every_place_does() {
    for seed in [1, 2, 3, 4] {
        let mut state = State::from(generated::seeded(seed, 4));
        for (at, change) in generated(seed, 600).into_iter().enumerate() {
            apply_to(&mut state, change);
            assert!(state.places_are_whole(), "seed {seed}, change {at}");
        }
    }
}
