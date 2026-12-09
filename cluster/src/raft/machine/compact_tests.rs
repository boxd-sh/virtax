//! Rules 3's compact entries in a node's own log. Which test shows which case:
//! - the border, text up to the raise and for what was appended before the
//!   node applied it, compact after: `the_log_is_text_until_the_node_applied_the_raise_and_compact_after`
//! - a node restarted across the raise: `a_node_started_again_across_the_raise_reads_both_forms_and_writes_compact`
//! - a log with both forms purged through the border: `a_log_purged_through_the_border_reads_on`
//! - the replay from a base before the raise (the rollout's replay gate):
//!   `the_replay_from_a_base_before_the_raise_ends_where_the_node_did`
//! - a snapshot built and installed after the raise: `a_snapshot_made_after_the_raise_is_installed_and_the_log_goes_on_compact`
//! - a build that applies only rules 1 to 2: `a_build_of_rules_one_to_two_is_held_at_the_raise_and_writes_text_on`
//! - rules 3 change nothing in apply: `apply::rules_tests` beside apply.
//!
//! Between nodes: `raft::network::compact_tests` and `cluster/tests/compact.rs`.

use openraft::entry::RaftEntry;
use openraft::storage::{IOFlushed, RaftSnapshotBuilder};
use openraft::type_config::alias::CommittedLeaderIdOf;
use openraft::vote::RaftLeaderId;

use super::*;
use crate::proto::{self, change::Change as Kind};
use crate::raft::Proposal;
use crate::raft::entry::COMPACT;

fn id(index: u64) -> LogIdOf<Types> {
    LogIdOf::<Types>::new(CommittedLeaderIdOf::<Types>::new(1, 7), index)
}

fn entry(index: u64, change: Kind) -> EntryOf<Types> {
    EntryOf::<Types>::new_normal(
        id(index),
        Proposal {
            from: String::from("ctl-0"),
            change: proto::Change {
                change: Some(change),
            }
            .encode_to_vec(),
            trace: None,
        },
    )
}

fn network(index: u64) -> EntryOf<Types> {
    entry(
        index,
        Kind::CreateNetwork(proto::CreateNetwork {
            id: format!("n{index}"),
            made: None,
            described: None,
            range: None,
        }),
    )
}

fn raise(index: u64, to: u32) -> EntryOf<Types> {
    entry(index, Kind::RaiseRules(proto::RaiseRules { to }))
}

/// What applying entries makes, apart from any node.
fn reference(entries: &[EntryOf<Types>]) -> State {
    let mut kept = Kept {
        applied: None,
        membership: StoredMembershipOf::<Types>::default(),
        state: State::default(),
    };
    for one in entries {
        applied_one(&mut kept, &crate::told::Told::default(), one.clone()).expect("applied");
    }
    kept.state
}

async fn open(directory: &std::path::Path) -> (Log, Machine) {
    let mut log = Log::open(&directory.join("log")).expect("the log opens");
    let machine = Machine::open(&directory.join("state.sqlite"), &mut log)
        .await
        .expect("the state opens");
    (log, machine)
}

/// Appends `entries` to the log, as a node does before it applies them, and
/// applies them.
async fn appended_and_applied(log: &mut Log, machine: &mut Machine, entries: Vec<EntryOf<Types>>) {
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
    machine.settled().expect("kept");
}

/// Whether each entry from `from` to `to` is stored compact.
async fn forms(log: &Log, from: u64, to: u64) -> Vec<bool> {
    let mut forms = Vec::new();
    for index in from..=to {
        let stored = log.stored(index).await.expect("stored");
        forms.push(stored[0] == COMPACT);
    }
    forms
}

/// Entries 1 to 5, the raise to rules 3 at 6 appended with 7 and 8 in one
/// batch, then 9 and 10: what a node writes and applies across the raise.
fn across() -> Vec<Vec<EntryOf<Types>>> {
    vec![
        (1..=5).map(network).collect(),
        vec![raise(6, 3), network(7), network(8)],
        vec![network(9), network(10)],
    ]
}

#[tokio::test]
async fn the_log_is_text_until_the_node_applied_the_raise_and_compact_after() {
    let directory = tempfile::tempdir().expect("a directory");
    let (mut log, mut machine) = open(directory.path()).await;
    for batch in across() {
        appended_and_applied(&mut log, &mut machine, batch).await;
    }
    assert_eq!(
        forms(&log, 1, 10).await,
        [
            false, false, false, false, false, false, false, false, true, true
        ],
        "text through the batch the raise came in, appended before the node applied it; compact after"
    );
    assert_eq!(crate::rules_of(&machine.shared().current().state), 3);
    let all: Vec<EntryOf<Types>> = across().into_iter().flatten().collect();
    assert!(*machine.shared().current().state == reference(&all));
    let read = log.try_get_log_entries(1..=10).await.expect("read");
    assert_eq!(read, all, "both forms read back as the entries they were");
}

#[tokio::test]
async fn a_node_started_again_across_the_raise_reads_both_forms_and_writes_compact() {
    let directory = tempfile::tempdir().expect("a directory");
    {
        let (mut log, mut machine) = open(directory.path()).await;
        machine.keep_after_entries = 1;
        for batch in across() {
            appended_and_applied(&mut log, &mut machine, batch).await;
        }
    }
    let (mut log, mut machine) = open(directory.path()).await;
    let mut all: Vec<EntryOf<Types>> = across().into_iter().flatten().collect();
    assert!(
        *machine.shared().current().state == reference(&all),
        "started again on a log of both forms"
    );
    appended_and_applied(&mut log, &mut machine, vec![network(11)]).await;
    all.push(network(11));
    assert_eq!(forms(&log, 11, 11).await, [true], "it goes on compact");
    assert!(*machine.shared().current().state == reference(&all));
    drop(machine);
    drop(log);
    let (_log, machine) = open(directory.path()).await;
    assert!(
        *machine.shared().current().state == reference(&all),
        "and opens again"
    );
}

#[tokio::test]
async fn a_log_purged_through_the_border_reads_on() {
    let directory = tempfile::tempdir().expect("a directory");
    let all: Vec<EntryOf<Types>> = across().into_iter().flatten().collect();
    {
        let (mut log, mut machine) = open(directory.path()).await;
        machine.keep_after_entries = 1;
        machine.replay_stride = 1;
        for batch in across() {
            appended_and_applied(&mut log, &mut machine, batch).await;
        }
        log.purge(id(9)).await.expect("purged");
        assert!(log.stored(8).await.is_none(), "the text entries are gone");
        assert_eq!(forms(&log, 10, 10).await, [true]);
    }
    let (mut log, machine) = open(directory.path()).await;
    assert!(*machine.shared().current().state == reference(&all));
    let state = log.get_log_state().await.expect("the log's state");
    assert_eq!(state.last_log_id.map(|id| id.index), Some(10));
}

#[tokio::test]
async fn the_replay_from_a_base_before_the_raise_ends_where_the_node_did() {
    let directory = tempfile::tempdir().expect("a directory");
    let all: Vec<EntryOf<Types>> = across().into_iter().flatten().collect();
    {
        let (mut log, mut machine) = open(directory.path()).await;
        machine.keep_after_entries = 1;
        machine.replay_stride = 1_000;
        for batch in across() {
            appended_and_applied(&mut log, &mut machine, batch).await;
        }
        assert_eq!(
            machine.base,
            Some(5),
            "the replay base lies before the raise"
        );
    }
    let (base, at, state) = crate::raft::replay(directory.path())
        .await
        .expect("replayed");
    assert_eq!((base, at), (Some(5), 10));
    assert!(
        state == reference(&all),
        "replayed over text and compact entries alike"
    );
}

#[tokio::test]
async fn a_snapshot_made_after_the_raise_is_installed_and_the_log_goes_on_compact() {
    let made = tempfile::tempdir().expect("a directory");
    let (mut log, mut machine) = open(made.path()).await;
    for batch in across() {
        appended_and_applied(&mut log, &mut machine, batch).await;
    }
    let snapshot = machine
        .get_snapshot_builder()
        .await
        .build_snapshot()
        .await
        .expect("built");
    let taking = tempfile::tempdir().expect("a directory");
    let (mut other_log, mut other) = open(taking.path()).await;
    other
        .install_snapshot(&snapshot.meta, snapshot.snapshot)
        .await
        .expect("installed");
    assert_eq!(crate::rules_of(&other.shared().current().state), 3);
    appended_and_applied(&mut other_log, &mut other, vec![network(11)]).await;
    assert_eq!(
        forms(&other_log, 11, 11).await,
        [true],
        "a node that took the state from a snapshot writes compact"
    );
    let mut all: Vec<EntryOf<Types>> = across().into_iter().flatten().collect();
    all.push(network(11));
    assert!(*other.shared().current().state == reference(&all));
}

#[tokio::test]
async fn a_build_of_rules_one_to_two_is_held_at_the_raise_and_writes_text_on() {
    let directory = tempfile::tempdir().expect("a directory");
    let mut log = Log::open(&directory.path().join("log")).expect("the log opens");
    let mut machine = Machine::open_applying(
        &directory.path().join("state.sqlite"),
        &mut log,
        proto::Applies { from: 1, to: 2 },
    )
    .await
    .expect("the state opens");
    for batch in across() {
        appended_and_applied(&mut log, &mut machine, batch).await;
    }
    assert!(
        machine
            .shared()
            .held()
            .is_some_and(|why| why.contains("rules 3")),
        "held up at the raise, as a build that cannot apply the agreed rules always was"
    );
    assert!(
        *machine.shared().current().state == reference(&across()[0]),
        "its state stays as it was before the raise"
    );
    assert_eq!(
        forms(&log, 1, 10).await,
        [false; 10],
        "it never applied the raise, so it writes text, which the build it stands for reads"
    );
}
