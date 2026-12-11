//! Long generated logs of every kind of change must leave, after every
//! change and at every one of the rules 1 to 4, the same state and the same
//! outcome as the build before. "The same state" is the whole state written
//! out in one fixed way (every map in the order of its keys, see
//! `canonical`), so nothing of it escapes; what each run came to is a chain
//! of SHA-256 digests over each change's outcome and the state it left, and
//! the fixtures keep the first four bytes of the chain after every change,
//! so a difference is found at the very change that made it.
//!
//! The fixtures are written by the commit before, never by hand:
//! cluster/tests/same-state/make BASE runs this very test there, in write
//! mode, and puts what it wrote here.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

#[path = "same_state/adapter.rs"]
mod adapter;
#[path = "same_state/canonical.rs"]
mod canonical;
#[path = "same_state/generator.rs"]
mod generator;

use sha2::{Digest, Sha256};
use virtax_cluster::apply::Outcome;
use virtax_cluster::proto;
use virtax_machine::proto as model;

const STEPS: usize = 1_500;
const SEEDS: [u64; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
const RULES: [u32; 4] = [1, 2, 3, 4];
/// The runs whose last state is kept whole as well, in the canonical form.
const WHOLE: [(u64, u32); 2] = [(1, 4), (2, 1)];
const WRITE: &str = "VIRTAX_WRITE_SAME_STATE";

fn fixtures() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("same-state")
}

fn kind(change: &proto::Change) -> String {
    let debug = format!("{:?}", change.change);
    let name = debug
        .trim_start_matches("Some(")
        .split(['(', ' ', '{'])
        .next()
        .unwrap_or_default()
        .to_owned();
    match &change.change {
        Some(proto::change::Change::Reported(reported)) => {
            let inner = format!("{:?}", reported.reported);
            let inner = inner
                .trim_start_matches("Some(")
                .split(['(', ' ', '{'])
                .next()
                .unwrap_or_default()
                .to_owned();
            format!("Reported::{inner}")
        }
        _ => name,
    }
}

/// What a run of `changes` at `rules` from `seed`'s start came to: the
/// first four bytes of the chain after each change, how many went through,
/// and the last state. One state is kept across the whole run and given
/// each change as a node gives it; the chain covers, for each change, the
/// whole outcome (the answer's type and its message, or the refusal's
/// reason, detail type and detail) and the whole state, each written out the
/// one way.
struct Run {
    marks: Vec<u8>,
    done: std::collections::BTreeMap<String, (usize, usize)>,
    last: adapter::Whole,
}

fn run(shape: &canonical::Shape, seed: u64, rules: u32, changes: &[proto::Change]) -> Run {
    let mut state = adapter::hold_whole(&generator::start(rules, seed));
    let mut chain = [0u8; 32];
    let mut marks = Vec::with_capacity(changes.len() * 4);
    let mut done = std::collections::BTreeMap::new();
    for change in changes {
        let tally: &mut (usize, usize) = done.entry(kind(change)).or_default();
        let mut next = Sha256::new();
        next.update(chain);
        match adapter::apply(&mut state, change.clone()) {
            Outcome::Done(answer) => {
                tally.0 += 1;
                next.update(b"done");
                next.update(answer.type_name.as_bytes());
                next.update(canonical::canonical_message(
                    shape,
                    &answer.type_name,
                    &answer.bytes,
                ));
            }
            Outcome::Refused(refusal) => {
                tally.1 += 1;
                next.update(b"refused");
                next.update(refusal.reason.as_bytes());
                next.update(refusal.detail_type.as_bytes());
                next.update(canonical::canonical_message(
                    shape,
                    &refusal.detail_type,
                    &refusal.detail,
                ));
            }
        }
        next.update(canonical::canonical(shape, &adapter::whole(&state)));
        chain = next.finalize().into();
        marks.extend_from_slice(&chain[..4]);
    }
    Run {
        marks,
        done,
        last: adapter::whole(&state),
    }
}

fn name(seed: u64, rules: u32) -> String {
    format!("seed-{seed}.rules-{rules}")
}

#[test]
fn every_change_of_long_generated_logs_leaves_the_state_the_build_before_left() {
    let shape = canonical::Shape::of(&canonical::descriptors());
    let writing = std::env::var_os(WRITE).map(std::path::PathBuf::from);
    let mut differ = Vec::new();
    let mut tally: std::collections::BTreeMap<String, (usize, usize)> = Default::default();
    let runs: Vec<(u64, u32, Vec<proto::Change>, Run)> = std::thread::scope(|scope| {
        let shape = &shape;
        let started: Vec<_> = SEEDS
            .iter()
            .flat_map(|seed| RULES.iter().map(move |rules| (*seed, *rules)))
            .map(|(seed, rules)| {
                scope.spawn(move || {
                    let changes = generator::generated(seed, STEPS);
                    let ran = run(shape, seed, rules, &changes);
                    (seed, rules, changes, ran)
                })
            })
            .collect();
        started
            .into_iter()
            .map(|run| run.join().expect("a run"))
            .collect()
    });
    for (seed, rules, changes, ran) in runs {
        {
            for (kind, (done, refused)) in &ran.done {
                let all = tally.entry(kind.clone()).or_default();
                all.0 += done;
                all.1 += refused;
            }
            let whole = WHOLE.contains(&(seed, rules));
            if let Some(directory) = &writing {
                std::fs::create_dir_all(directory).expect("a directory for the fixtures");
                std::fs::write(directory.join(name(seed, rules)), &ran.marks).expect("written");
                if whole {
                    std::fs::write(
                        directory.join(format!("{}.last", name(seed, rules))),
                        canonical::canonical(&shape, &ran.last),
                    )
                    .expect("written");
                }
                continue;
            }
            let before = std::fs::read(fixtures().join(name(seed, rules))).unwrap_or_default();
            let at = ran
                .marks
                .chunks(4)
                .zip(before.chunks(4))
                .position(|(now, then)| now != then)
                .or((ran.marks.len() != before.len())
                    .then(|| before.len().min(ran.marks.len()) / 4));
            if let Some(at) = at {
                differ.push(format!(
                    "seed {seed}, rules {rules}: first differs at change {at} of {} ({})",
                    changes.len(),
                    changes.get(at).map(kind).unwrap_or_default()
                ));
            }
            if whole {
                let last = std::fs::read(fixtures().join(format!("{}.last", name(seed, rules))))
                    .unwrap_or_default();
                if last != canonical::canonical(&shape, &ran.last) {
                    differ.push(format!(
                        "seed {seed}, rules {rules}: the last state differs, in the canonical form"
                    ));
                }
            }
        }
    }
    println!("virtax-try: change kind: done / refused over every run");
    for (kind, (done, refused)) in &tally {
        println!("virtax-try:   {kind}: {done} / {refused}");
    }
    for line in &differ {
        println!("virtax-try: DIFFERS {line}");
    }
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}

#[test]
fn the_canonical_form_is_the_same_however_the_maps_were_filled() {
    let shape = canonical::Shape::of(&canonical::descriptors());
    let held = |carried: Vec<usize>, labels: Vec<usize>| {
        let mut rest = proto::State::default();
        for at in carried {
            rest.carried.insert(format!("m{at}"), format!("p{at}"));
        }
        let machine = proto::Placed {
            labels: labels
                .into_iter()
                .map(|at| (format!("k{at}"), format!("v{at}")))
                .collect(),
            ..Default::default()
        };
        let mut whole = prost::Message::encode_to_vec(&rest);
        let machines = proto::STATE_FIELDS
            .iter()
            .find(|(name, _)| *name == "machines")
            .map(|(_, number)| *number)
            .expect("the machines' field");
        prost::encoding::message::encode(machines, &machine, &mut whole);
        adapter::hold_whole(&whole)
    };
    let one = held((0..50).collect(), (0..20).collect());
    let mut two = held((0..50).rev().collect(), (0..20).rev().collect());
    assert_eq!(
        canonical::canonical(&shape, &adapter::whole(&one)),
        canonical::canonical(&shape, &adapter::whole(&two))
    );
    two.carried
        .insert(String::from("m0"), String::from("other"));
    assert_ne!(
        canonical::canonical(&shape, &adapter::whole(&one)),
        canonical::canonical(&shape, &adapter::whole(&two))
    );
}
