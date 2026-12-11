//! Two builds on one log across the raise to the fourth rules: one that
//! applies rules 1 to 3 and one that applies 1 to 4. The log is the one the
//! cluster's rules-four test generates (copies, captures and taken points,
//! each crossed or not), cut in two by the raise. Up to the raise both end in
//! the same state; from it the older build is held and applies nothing, and
//! the newer one applies the rest by the fourth rules.

use openraft::entry::RaftEntry;
use openraft::storage::IOFlushed;
use openraft::type_config::alias::CommittedLeaderIdOf;
use openraft::vote::RaftLeaderId;

use super::*;
use crate::apply::{Outcome, apply_to};
use crate::proto::{self, change::Change as Kind};
use crate::raft::Proposal;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

const THIRD: proto::Applies = proto::Applies { from: 1, to: 3 };

fn id(index: u64) -> LogIdOf<Types> {
    LogIdOf::<Types>::new(CommittedLeaderIdOf::<Types>::new(1, 7), index)
}

pub(super) fn generated() -> Vec<proto::Change> {
    let bytes = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/rules-four/log"),
    )
    .expect("the generated log");
    let mut rest = bytes.as_slice();
    let mut changes = Vec::new();
    while !rest.is_empty() {
        changes.push(proto::Change::decode_length_delimited(&mut rest).expect("a change"));
    }
    changes
}

pub(super) fn raise(to: u32) -> proto::Change {
    proto::Change {
        change: Some(Kind::RaiseRules(proto::RaiseRules { to })),
    }
}

fn built(node: &str) -> proto::Change {
    proto::Change {
        change: Some(Kind::Built(proto::Built {
            node: String::from(node),
            build: String::from("b"),
            applies: Some(crate::APPLIES),
        })),
    }
}

/// The rules raised to 3, the control node's build said, the first part of
/// the log, the workers' builds said, the raise to 4, and the rest: with the index of the raise to 4.
fn changes() -> (Vec<proto::Change>, usize) {
    let log = generated();
    let (first, rest) = log.split_at(log.len() / 2);
    let mut changes = vec![raise(3), built("ctl-0")];
    changes.extend_from_slice(first);
    changes.extend([built("w1"), built("w2")]);
    let raised = changes.len();
    changes.push(raise(4));
    changes.extend_from_slice(rest);
    (changes, raised)
}

pub(super) fn entries(changes: &[proto::Change]) -> Vec<EntryOf<Types>> {
    changes
        .iter()
        .enumerate()
        .map(|(at, change)| {
            EntryOf::<Types>::new_normal(
                id(at as u64 + 1),
                Proposal {
                    from: String::from("ctl-0"),
                    change: change.encode_to_vec(),
                    trace: None,
                },
            )
        })
        .collect()
}

pub(super) fn applied(changes: &[proto::Change]) -> State {
    let mut state = State::default();
    for change in changes {
        apply(&mut state, change.clone());
    }
    state
}

pub(super) async fn fed(
    applies: proto::Applies,
    changes: &[proto::Change],
) -> (State, Option<String>) {
    let directory = tempfile::tempdir().expect("a directory");
    let mut log = Log::open(&directory.path().join("log")).expect("the log opens");
    let mut machine =
        Machine::open_applying(&directory.path().join("state.sqlite"), &mut log, applies)
            .await
            .expect("the state opens");
    let entries = entries(changes);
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
        .expect("applied, as far as it can");
    (machine.kept.state.clone(), machine.shared().held())
}

#[tokio::test]
async fn a_build_of_the_third_rules_and_one_of_the_fourth_agree_up_to_the_raise_and_only_the_newer_goes_on()
 {
    let (changes, raised) = changes();
    let before = applied(&changes[..raised]);
    assert_eq!(crate::rules_of(&before), 3);
    let (older, held) = fed(THIRD, &changes).await;
    assert!(
        older == before,
        "the older build ends where both were at the raise"
    );
    assert!(
        held.is_some_and(|why| why.contains("rules 4")),
        "and is held there"
    );
    let (newer, held) = fed(crate::APPLIES, &changes).await;
    assert_eq!(held, None);
    assert_eq!(crate::rules_of(&newer), 4);
    assert!(newer == applied(&changes), "the newer applies everything");
    let (newer_to_the_raise, _) = fed(crate::APPLIES, &changes[..raised]).await;
    assert!(
        newer_to_the_raise == before,
        "the newer build is where the older is up to the raise"
    );
    let mut third = before.clone();
    for change in &changes[raised + 1..] {
        apply(&mut third, change.clone());
    }
    assert_eq!(
        crate::rules_of(&third),
        3,
        "the rest of the log applied by the third rules"
    );
    assert!(
        newer != third,
        "the rest of the log ends elsewhere by the fourth rules than by the third"
    );
}
