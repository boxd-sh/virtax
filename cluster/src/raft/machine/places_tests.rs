//! The generated logs that read and write the pool's places
//! (tests/segments/generated.rs) applied by a machine in batches: what
//! readers are handed after each batch is the state one copy reaches
//! applying the log change by change, whether the machine brings a spare up
//! to date or copies what readers have; each version handed carries the
//! positions its batch wrote; and a node's view with its own change still on
//! its way is the state that change leaves.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use openraft::entry::RaftEntry;
use openraft::storage::IOFlushed;
use openraft::type_config::alias::CommittedLeaderIdOf;
use openraft::vote::RaftLeaderId;

use super::*;
use crate::proto::{self, change::Change as C, reported::Reported};
use crate::raft::Proposal;

use crate::test_logs::generated;

fn id(index: u64) -> LogIdOf<Types> {
    LogIdOf::<Types>::new(CommittedLeaderIdOf::<Types>::new(1, 7), index)
}

fn entry(index: u64, change: &Change) -> EntryOf<Types> {
    EntryOf::<Types>::new_normal(
        id(index),
        Proposal {
            from: String::from("ctl-0"),
            change: change.encode_to_vec(),
            trace: None,
        },
    )
}

async fn applied(log: &mut Log, machine: &mut Machine, entries: Vec<EntryOf<Types>>) {
    let last = entries.last().map(|entry| entry.log_id).expect("entries");
    log.append(entries.clone(), IOFlushed::noop())
        .await
        .expect("appended");
    log.save_committed(Some(last)).await.expect("committed");
    machine
        .apply(tokio_stream::iter(
            entries.into_iter().map(|entry| Ok((entry, None))),
        ))
        .await
        .expect("applied");
}

/// Whether `change` is applied to a node's own view as it is: a report of a
/// whole or kept state naming its places is applied there as its node's.
fn as_it_is(change: &Change) -> bool {
    !matches!(
        &change.change,
        Some(C::Reported(proto::Reported {
            reported: Some(Reported::Whole(_) | Reported::Kept(_)),
            made_of: Some(_),
            by,
            ..
        })) if by.is_empty()
    )
}

#[tokio::test]
async fn a_machine_applying_generated_logs_in_batches_hands_readers_the_state_one_copy_reaches() {
    for seed in [1, 2, 3, 4] {
        let changes = generated::generated(seed, 600);
        let directory = tempfile::tempdir().expect("a directory");
        let mut log = Log::open(&directory.path().join("log")).expect("the log opens");
        let mut machine = Machine::open(&directory.path().join("state.sqlite"), &mut log)
            .await
            .expect("the state opens");
        let opened = machine.shared().current();
        assert!(
            matches!(opened.touched.places, crate::raft::Written::Whole),
            "a state opened hands its places whole"
        );
        let mut reference = opened.state.as_ref().clone();
        let mut dice = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut roll = |sides: u64| {
            dice ^= dice << 13;
            dice ^= dice >> 7;
            dice ^= dice << 17;
            dice % sides
        };
        let mut held: Vec<Arc<State>> = Vec::new();
        let mut before = machine.shared().current().state;
        let mut at = 0usize;
        let mut batches = 0;
        let mut touched_any = 0;
        while at < changes.len() {
            let size = (1 + roll(40) as usize).min(changes.len() - at);
            let batch = &changes[at..at + size];
            let entries = batch
                .iter()
                .enumerate()
                .map(|(offset, change)| entry((at + offset + 1) as u64, change))
                .collect();
            for change in batch {
                apply::apply_to(&mut reference, change.clone());
            }
            applied(&mut log, &mut machine, entries).await;
            at += size;
            batches += 1;
            let current = machine.shared().current();
            assert!(
                *current.state == reference,
                "seed {seed}, after change {at}: readers have the state one copy reaches"
            );
            let crate::raft::Written::Since(touched) = &current.touched.places else {
                panic!(
                    "seed {seed}, after change {at}: a batch hands the places it wrote, not the whole"
                );
            };
            let now = current.state.segments();
            let was = before.segments();
            for (position, segment) in now.iter().enumerate() {
                if was.get(position) != Some(segment) {
                    assert!(
                        touched.contains(&(position as u32)),
                        "seed {seed}, after change {at}: position {position} changed and is not said touched"
                    );
                }
            }
            touched_any += usize::from(!touched.is_empty());
            before = Arc::clone(&current.state);
            match roll(4) {
                0 => held.push(Arc::clone(&current.state)),
                1 => held.clear(),
                _ => {}
            }
            if let Some(next) = changes.get(at).filter(|next| as_it_is(next)) {
                let repository = crate::Repository::new(Some(machine.shared()), "w1");
                repository.register(next.clone());
                let mut expected = reference.clone();
                apply::apply_to(&mut expected, next.clone());
                assert!(
                    *repository.merged() == expected,
                    "seed {seed}, after change {at}: the view with its own change on its way is the state that change leaves"
                );
            }
        }
        assert!(batches > 20, "seed {seed}: only {batches} batches");
        assert!(
            touched_any * 3 > batches,
            "seed {seed}: only {touched_any} of {batches} batches wrote a place"
        );
        assert!(
            machine.brought_up > 0 && machine.copied > 0,
            "seed {seed}: spares were brought up ({}) and copies made ({})",
            machine.brought_up,
            machine.copied
        );
    }
}
