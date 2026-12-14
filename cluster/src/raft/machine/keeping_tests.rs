//! The keep off the apply step: from the raise to the fifth rules a node
//! keeps its state in its store of rows on the keeper's thread. A keeper
//! that falls behind never holds applying up, and the log is let go of only
//! up to the last keep that is durable; a node killed between applying and
//! keeping starts again from the store's position and applies the log
//! after it.

use openraft::storage::IOFlushed;

use super::logged::{applied, entries, generated, raise};
use super::*;
use crate::proto::{self, change::Change as Kind};

const FIFTH: proto::Applies = proto::Applies { from: 1, to: 5 };

fn built(node: &str) -> proto::Change {
    proto::Change {
        change: Some(Kind::Built(proto::Built {
            node: String::from(node),
            build: String::from("b"),
            applies: Some(FIFTH),
        })),
    }
}

/// Every node's build said to apply the fifth rules, the raise to them and
/// a generated log after it: with how many changes end at the raise.
fn changes() -> (Vec<proto::Change>, usize) {
    let mut changes = vec![raise(4), built("ctl-0"), built("w1"), built("w2"), raise(5)];
    let raised = changes.len();
    changes.extend(generated());
    (changes, raised)
}

/// A log holding `changes`, none committed yet, and a machine of the fifth
/// rules opened over it at `directory`, which has applied none: a machine
/// opened over committed entries applies them as it opens.
async fn opened(directory: &Path, changes: &[proto::Change]) -> (Log, Machine) {
    let mut log = Log::open(&directory.join("log")).expect("the log opens");
    log.append(entries(changes), IOFlushed::noop())
        .await
        .expect("appended");
    let machine = Machine::open_applying(&directory.join("state.sqlite"), &mut log, FIFTH)
        .await
        .expect("the state opens");
    (log, machine)
}

async fn applying(machine: &mut Machine, entries: &[EntryOf<Types>]) {
    machine
        .apply(tokio_stream::iter(
            entries.iter().cloned().map(|entry| Ok((entry, None))),
        ))
        .await
        .expect("applied");
}

#[tokio::test]
async fn a_keeper_that_falls_behind_never_holds_applying_up_and_the_log_waits_for_its_keeps() {
    let (changes, raised) = changes();
    let all = entries(&changes);
    let directory = tempfile::tempdir().expect("a directory");
    let (log, mut machine) = opened(directory.path(), &changes).await;
    applying(&mut machine, &all[..raised]).await;
    machine.keep().expect("the raise is kept");
    let kept_at = log.kept();
    let at_the_raise = kept_at.load(Ordering::Acquire);
    assert_eq!(
        at_the_raise,
        raised as u64 + 1,
        "the log is let go of up to the raise, kept"
    );
    let keeping = machine
        .keeping
        .as_ref()
        .expect("kept by rows from the raise");
    keeping.stall();
    let mut told = machine.shared().agreed();
    for batch in all[raised..].chunks(3) {
        applying(&mut machine, batch).await;
    }
    let mut last_told = None;
    while let Ok(agreed) = told.try_recv() {
        last_told = Some(agreed.at);
    }
    assert_eq!(
        last_told,
        Some(Position(changes.len() as u64)),
        "every change was told as agreed before it was kept"
    );
    let keeping = machine.keeping.as_ref().expect("still kept by rows");
    assert!(
        keeping.holds_back(),
        "with the channel full, applying lays its hands over one another and goes on"
    );
    assert_eq!(
        kept_at.load(Ordering::Acquire),
        at_the_raise,
        "nothing after the last durable keep is let go of"
    );
    assert_eq!(
        keeping
            .durable()
            .and_then(|at| at.applied)
            .map(|id| id.index),
        Some(raised as u64),
        "the keeper wrote nothing while stalled"
    );
    assert!(
        *machine.shared().current().state == applied(&changes),
        "readers were handed every change before it was kept"
    );
    keeping.go_on();
    machine.keep().expect("kept once the keeper goes on");
    assert_eq!(
        kept_at.load(Ordering::Acquire),
        changes.len() as u64 + 1,
        "once kept, the whole log may be let go of"
    );
    let state = State::clone(&machine.kept.state);
    drop(machine);
    let store = Keeper::open(&store_place(&directory.path().join("state.sqlite")))
        .expect("the store opens");
    let (at, kept) = store.read().expect("read").expect("a position");
    assert_eq!(at.applied.map(|id| id.index), Some(changes.len() as u64));
    assert!(kept == state, "the store holds the state at its position");
}

#[tokio::test]
async fn a_node_killed_between_applying_and_keeping_starts_from_the_keep_and_applies_the_rest() {
    let (changes, raised) = changes();
    let all = entries(&changes);
    let directory = tempfile::tempdir().expect("a directory");
    let (log, mut machine) = opened(directory.path(), &changes).await;
    applying(&mut machine, &all[..raised]).await;
    machine.keep().expect("the raise is kept");
    machine
        .keeping
        .as_ref()
        .expect("kept by rows from the raise")
        .stall();
    applying(&mut machine, &all[raised..]).await;
    machine.keeping.as_mut().expect("still kept by rows").kill();
    machine.on_disk = machine.kept.applied;
    drop(machine);
    drop(log);

    let store = Keeper::open(&store_place(&directory.path().join("state.sqlite")))
        .expect("the store opens");
    let (at, _) = store.read().expect("read").expect("a position");
    assert_eq!(
        at.applied.map(|id| id.index),
        Some(raised as u64),
        "the store stands at the last keep before the kill"
    );
    drop(store);

    let mut log = Log::open(&directory.path().join("log")).expect("the log opens again");
    let last = all.last().map(|entry| entry.log_id).expect("entries");
    log.save_committed(Some(last)).await.expect("committed");
    let machine = Machine::open_applying(&directory.path().join("state.sqlite"), &mut log, FIFTH)
        .await
        .expect("the state opens again");
    assert_eq!(
        machine.kept.applied.map(|id| id.index),
        Some(changes.len() as u64),
        "it applies the log after the store's position"
    );
    assert!(
        *machine.kept.state == applied(&changes),
        "and ends where the node was"
    );
}

#[tokio::test]
async fn hands_laid_over_one_another_keep_what_the_last_left() {
    let (changes, raised) = changes();
    let all = entries(&changes);
    let directory = tempfile::tempdir().expect("a directory");
    let (_log, mut machine) = opened(directory.path(), &changes).await;
    applying(&mut machine, &all[..raised]).await;
    machine.keep().expect("the raise is kept");
    machine
        .keeping
        .as_ref()
        .expect("kept by rows from the raise")
        .stall();
    for entry in &all[raised..] {
        applying(&mut machine, std::slice::from_ref(entry)).await;
    }
    machine.keeping.as_ref().expect("kept by rows").go_on();
    machine.keep().expect("kept");
    let state = State::clone(&machine.kept.state);
    drop(machine);
    let store = Keeper::open(&store_place(&directory.path().join("state.sqlite")))
        .expect("the store opens");
    let (_, kept) = store.read().expect("read").expect("a position");
    assert!(
        kept == state,
        "every change's rows, merged by key, leave the store at the state"
    );
}
