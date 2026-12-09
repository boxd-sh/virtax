//! Long generated logs of the changes that read and write the pool's places
//! (grants with more places and places granted twice, wholes and kept states
//! with and without their places, freezes, give-backs, what a worker's
//! storage keeps, memory regions and points taken, copies, captures, stops,
//! hibernations, moves, switches and moves brought back, removals of disks,
//! points and machines, drops, and workers leaving), applied by this build,
//! must leave after every change the same state, encoded, and the same
//! outcome, as the build before; and no change moves or takes out a place
//! listed before it the pool's places were read and written
//! through one interface (ef19b9f8).
//!
//! This build applies each log to one state kept across the whole log, as a
//! node keeps it, never one made again from a bare state for each change.
//!
//! What each log came to there is a chain of SHA-256 digests over each
//! change's outcome and the state it left, encoded: equal chains are equal
//! states after every change. The digests were made by ef19b9f8's build with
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

/// For each seed, the chains ef19b9f8 came to at the third and the fourth
/// rules.
const BEFORE: [(u64, &str, &str); 8] = [
    (
        1,
        "e52e868f7e191201d787898a8b030869f8681126a7454b67fb7a7d415ad2b5f8",
        "7f05f36668a3a95a3cc97db361ffa1774430457a89e9d9eea236b718b00770c7",
    ),
    (
        2,
        "19a485e743834b9800d37af34dc8abf742f954a6244681b70eeac533fc99f5d1",
        "802bf298946e5e3eb57ebdef2ecc0d27c1ac766f739eb9fdf7cf332957eb823a",
    ),
    (
        3,
        "275307d93a3187b8c3864d01a1e1834fcfc82d9fc66f85f272e6c18342951ac7",
        "0ddb6ce8629e7f9b29e3cf2e4dc592208fb7b540d04ebd30246be81cba75efed",
    ),
    (
        4,
        "d1230fd0a49123b4de96eb560de579b68543299094fd5d44a9fddb585cad0552",
        "548379e0b9de1892a39200d99e2c037ed4e99bd8164d02f08c32166f35ea0d31",
    ),
    (
        5,
        "238e1130afcacab8fffa3ee4d46c8fc188dc2a180c3e18368a0d58c616f25cea",
        "47065d97255063bf7635f206f37da2105b0056035d4995cddc1d15666f3d906a",
    ),
    (
        6,
        "70c21bb2380fb43adfef06a752c2eec75c1d5a05cc9a408356bb51d3a9e28a82",
        "df80d24ee79bfc33261968974f8eab914af9c52c9c4a8b50ed91a73677d74a0a",
    ),
    (
        7,
        "8428084f0403a4fc4c61df76314da28648e1b1d477ce01ae3175afb51f829b45",
        "2eccd8f8db7dc2958547df689d59bf51ae4b9a5421de07a34cfe3470936ce04a",
    ),
    (
        8,
        "cbaa6e8eba5eaae0a83a94bff49225bedf3e1f9d73179f3faf94e8d10e5c6afd",
        "9d2e20f92c4bd82ff2a99d73c667255864605deb8fdbc2b2892e339986419567",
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

/// Whole, maps and all, two logs end where they ended at ef19b9f8: its
/// `apply_log` example wrote the fixtures.
#[test]
fn two_generated_logs_end_in_the_whole_state_the_build_before_left() {
    assert!(left(4, &generated(1, STEPS)) == fixture("seed-1.fourth"));
    assert!(left(3, &generated(2, STEPS)) == fixture("seed-2.third"));
}
