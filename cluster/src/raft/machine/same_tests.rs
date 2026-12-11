//! The generated logs of the `same_state` test, taken through the way a node
//! really holds the state: one state kept across the whole log, a state
//! machine applying it in batches (its copies brought up again, readers
//! holding some of them, and the node opened again from what it kept at
//! entries the dice pick, so that every list is numbered anew there), and
//! the view a node works out with its own changes laid over what is agreed.
//! Each must be, after every change, exactly what the state built afresh
//! from the agreed state and the change is: the build's own oracle, which
//! the `same_state` test holds to the build before.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use std::sync::Arc;

use openraft::entry::RaftEntry;
use openraft::storage::IOFlushed;
use openraft::type_config::alias::CommittedLeaderIdOf;
use openraft::vote::RaftLeaderId;
use sha2::{Digest, Sha256};

use super::*;
use crate::proto;
use crate::raft::Proposal;
use virtax_machine::proto as model;

#[path = "../../../tests/same_state/canonical.rs"]
mod canonical;
#[path = "../../../tests/same_state/generator.rs"]
mod generator;

const STEPS: usize = 1_500;
const SEEDS: [u64; 3] = [11, 12, 13];
const RULES: [u32; 4] = [1, 2, 3, 4];
/// The node whose own changes are laid over what is agreed in the view.
const OWN: &str = "w1";

fn id(index: u64) -> LogIdOf<Types> {
    LogIdOf::<Types>::new(CommittedLeaderIdOf::<Types>::new(1, 7), index)
}

fn entry(index: u64, change: &proto::Change) -> EntryOf<Types> {
    EntryOf::<Types>::new_normal(
        id(index),
        Proposal {
            from: String::from("ctl-0"),
            change: change.encode_to_vec(),
            trace: None,
        },
    )
}

/// The state written out the one way, from what its keep writes.
fn digest(shape: &canonical::Shape, state: &crate::state::State) -> [u8; 32] {
    Sha256::digest(canonical::canonical_message(
        shape,
        "virtax.cluster.State",
        &state.encode(),
    ))
    .into()
}

/// The state after each change, built afresh: the agreed state of the change
/// before, read anew from what it writes, and given the change.
fn oracle(
    shape: &canonical::Shape,
    seed: u64,
    rules: u32,
    changes: &[proto::Change],
) -> Vec<([u8; 32], crate::state::State, [u8; 32])> {
    let mut before = crate::state::State::decode(&generator::start(rules, seed))
        .expect("a start the harness wrote reads")
        .encode();
    changes
        .iter()
        .map(|change| {
            let mut state = crate::state::State::decode(&before).expect("afresh");
            let outcome = apply::apply_to(&mut state, change.clone());
            before = state.encode();
            (digest(shape, &state), state, told(shape, &outcome))
        })
        .collect()
}

/// The whole of what applying a change came to, written out the one way.
fn told(shape: &canonical::Shape, outcome: &apply::Outcome) -> [u8; 32] {
    let mut said = Sha256::new();
    match outcome {
        apply::Outcome::Done(answer) => {
            said.update(answer.type_name.as_bytes());
            said.update(canonical::canonical_message(
                shape,
                &answer.type_name,
                &answer.bytes,
            ));
        }
        apply::Outcome::Refused(refusal) => {
            said.update(refusal.reason.as_bytes());
            said.update(refusal.detail_type.as_bytes());
            said.update(canonical::canonical_message(
                shape,
                &refusal.detail_type,
                &refusal.detail,
            ));
        }
    }
    said.finalize().into()
}

/// The view `state` gives with `own` laid over it, built afresh.
fn view_afresh(state: &crate::state::State, own: &[proto::Change]) -> crate::state::State {
    let mut view = crate::state::State::decode(&state.encode()).expect("afresh");
    for change in own {
        let _ = apply::apply_own(&mut view, change.clone(), OWN);
    }
    view
}

async fn open(directory: &std::path::Path) -> (Log, Machine) {
    let mut log = Log::open(&directory.join("log")).expect("the log opens");
    let machine = Machine::open(&directory.join("state.sqlite"), &mut log)
        .await
        .expect("the state opens");
    (log, machine)
}

/// One generated log at `rules`, through every way a node holds the state.
async fn through_a_node(shape: &canonical::Shape, seed: u64, rules: u32) -> Vec<String> {
    let changes = generator::generated(seed, STEPS);
    let afresh = oracle(shape, seed, rules, &changes);
    let mut differ = Vec::new();

    let mut held = crate::state::State::decode(&generator::start(rules, seed))
        .expect("a start the harness wrote reads");
    for (at, change) in changes.iter().enumerate() {
        let outcome = apply::apply_to(&mut held, change.clone());
        if digest(shape, &held) != afresh[at].0 || told(shape, &outcome) != afresh[at].2 {
            differ.push(format!(
                "seed {seed}, rules {rules}: one state kept across the log differs at change {at}"
            ));
            break;
        }
    }

    let directory = tempfile::tempdir().expect("a directory");
    let (mut log, mut machine) = open(directory.path()).await;
    machine.kept.state = crate::state::State::decode(&generator::start(rules, seed))
        .expect("a start the harness wrote reads");
    machine.publish();
    machine.keep().expect("kept");
    let dice = std::cell::Cell::new(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let roll = |sides: u64| {
        let next = dice.get() ^ (dice.get() << 13);
        let next = next ^ (next >> 7);
        let next = next ^ (next << 17);
        dice.set(next);
        next % sides
    };
    let mut readers: Vec<Arc<crate::state::State>> = Vec::new();
    let mut next = 0usize;
    while next < changes.len() {
        let last = (next + 1 + roll(8) as usize).min(changes.len());
        let batch = &changes[next..last];
        let agreed_before = match next {
            0 => crate::state::State::decode(&generator::start(rules, seed))
                .expect("a start the harness wrote reads"),
            _ => afresh[next - 1].1.clone(),
        };
        let repository = crate::repository::Repository::new(Some(machine.shared()), OWN);
        for change in batch {
            repository.register(change.clone());
        }
        let view = repository.merged();
        if digest(shape, &view) != digest(shape, &view_afresh(&agreed_before, batch)) {
            differ.push(format!(
                "seed {seed}, rules {rules}: the view with its own changes laid over differs before change {next}"
            ));
            break;
        }
        drop(view);
        drop(repository);
        let entries: Vec<EntryOf<Types>> = batch
            .iter()
            .enumerate()
            .map(|(offset, change)| entry((next + offset + 1) as u64, change))
            .collect();
        log.append(entries.clone(), IOFlushed::noop())
            .await
            .expect("appended");
        log.save_committed(Some(id(last as u64)))
            .await
            .expect("committed");
        machine
            .apply(tokio_stream::iter(
                entries.into_iter().map(|entry| Ok((entry, None))),
            ))
            .await
            .expect("applied");
        next = last;
        let current = machine.shared().current();
        if digest(shape, &current.state) != afresh[next - 1].0 {
            differ.push(format!(
                "seed {seed}, rules {rules}: what readers are handed differs after change {}",
                next - 1
            ));
            break;
        }
        match roll(12) {
            0 => readers.push(Arc::clone(&current.state)),
            1 => readers.clear(),
            2 => {
                machine.keep().expect("kept");
                drop(machine);
                drop(log);
                (log, machine) = open(directory.path()).await;
                let opened = machine.shared().current();
                if opened.at.0 != next as u64 || digest(shape, &opened.state) != afresh[next - 1].0
                {
                    differ.push(format!(
                        "seed {seed}, rules {rules}: the node opened again at change {} differs",
                        next - 1
                    ));
                    break;
                }
            }
            _ => {}
        }
    }
    differ
}

#[test]
fn a_node_holds_exactly_the_state_built_afresh_after_every_change_of_long_generated_logs() {
    let shape = canonical::Shape::of(&canonical::descriptors());
    let differ: Vec<String> = std::thread::scope(|scope| {
        let shape = &shape;
        let started: Vec<_> = SEEDS
            .iter()
            .flat_map(|seed| RULES.iter().map(move |rules| (*seed, *rules)))
            .map(|(seed, rules)| {
                scope.spawn(move || {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("a runtime")
                        .block_on(through_a_node(shape, seed, rules))
                })
            })
            .collect();
        started
            .into_iter()
            .flat_map(|run| run.join().expect("a run"))
            .collect()
    });
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}
