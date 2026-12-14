//! The keep off the apply step: from the raise to the fifth rules a node
//! keeps its state in its store of rows on the keeper's thread. A keeper
//! that falls behind never holds applying up, and the log is let go of only
//! up to the last keep that is durable; a node killed between applying and
//! keeping starts again from the store's position and applies the log
//! after it.

use openraft::storage::IOFlushed;

use super::fourth_tests::{applied, entries, generated, raise};
use super::*;
use crate::proto::{self, change::Change as Kind};
use keeping::Keeping;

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
    for batch in all[raised..].chunks(3) {
        applying(&mut machine, batch).await;
    }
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

fn network(id: String) -> proto::Change {
    proto::Change {
        change: Some(Kind::CreateNetwork(proto::CreateNetwork {
            id,
            made: None,
            described: None,
            range: None,
        })),
    }
}

/// Waits, at most five seconds, until the keeper says what is applied is
/// not kept, and says why.
async fn unkept(machine: &mut Machine) -> String {
    let keeping = machine.keeping.as_mut().expect("kept by rows");
    for _ in 0..250 {
        if let Some(why) = keeping.trouble() {
            return why;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the keeper never said the keep failed");
}

#[tokio::test]
async fn a_row_whose_key_the_store_cannot_keep_fails_the_keep_in_words_and_holds_the_node() {
    let (mut changes, raised) = changes();
    let id = "n".repeat(70_000);
    changes.push(network(id.clone()));
    changes.push(network(String::from("after")));
    let all = entries(&changes);
    let directory = tempfile::tempdir().expect("a directory");
    let (_log, mut machine) = opened(directory.path(), &changes).await;
    applying(&mut machine, &all[..raised]).await;
    machine.keep().expect("the raise is kept");
    let last = all.len() - 1;
    applying(&mut machine, &all[raised..last]).await;
    let why = unkept(&mut machine).await;
    let words =
        "a row of networks has a key of 70002 bytes, longer than the 65535 bytes the store keeps";
    assert_eq!(
        why, words,
        "the keep fails in words, and the keeper goes on"
    );
    assert!(machine.keeping.as_ref().is_some_and(Keeping::running));

    let after = tokio::time::timeout(
        Duration::from_millis(500),
        machine.apply(tokio_stream::iter([Ok((all[last].clone(), None))])),
    )
    .await;
    assert!(
        after.is_err(),
        "a node that cannot keep its state applies nothing"
    );
    assert_eq!(
        machine.shared().unkept(),
        Some(format!("this node cannot keep its state: {words}")),
        "and is held, in words"
    );
    assert!(
        machine
            .shared()
            .current()
            .state
            .table::<crate::state::Networks>()
            .get(&String::from("after"))
            .is_none()
    );

    assert!(!machine.shared().stopped(Duration::from_millis(1)).await);
    let stopped = tokio::time::timeout(
        Duration::from_secs(5),
        machine.apply(tokio_stream::iter([Ok((all[last].clone(), None))])),
    )
    .await
    .expect("a held node that stops stops waiting");
    assert_eq!(
        stopped.expect_err("nothing is applied").to_string(),
        format!("this node cannot keep its state: {words}")
    );
    let dropped = tokio::task::spawn_blocking(move || drop(machine));
    tokio::time::timeout(Duration::from_secs(5), dropped)
        .await
        .expect("the node stops in bounded time")
        .expect("and without a panic");
}

#[tokio::test]
async fn a_node_held_because_it_cannot_keep_its_state_keeps_again_when_the_cause_is_gone() {
    let (changes, raised) = changes();
    let all = entries(&changes);
    let directory = tempfile::tempdir().expect("a directory");
    let (_log, mut machine) = opened(directory.path(), &changes).await;
    applying(&mut machine, &all[..raised]).await;
    machine.keep().expect("the raise is kept");
    let half = raised + (all.len() - raised) / 2;
    machine.keeping.as_ref().expect("kept by rows").fail(true);
    applying(&mut machine, &all[raised..half]).await;
    assert_eq!(unkept(&mut machine).await, "the keep fails, for a test");

    let rest = || tokio_stream::iter(all[half..].iter().cloned().map(|entry| Ok((entry, None))));
    let held = tokio::time::timeout(Duration::from_millis(500), machine.apply(rest())).await;
    assert!(held.is_err(), "held while the keep fails");
    assert_eq!(
        machine.shared().unkept().as_deref(),
        Some("this node cannot keep its state: the keep fails, for a test")
    );

    machine.keeping.as_ref().expect("kept by rows").fail(false);
    tokio::time::timeout(Duration::from_secs(5), machine.apply(rest()))
        .await
        .expect("a node whose keep succeeds again applies again")
        .expect("applied");
    assert_eq!(machine.shared().unkept(), None, "and is no longer held");
    machine.keep().expect("kept");
    assert_eq!(
        machine
            .keeping
            .as_ref()
            .and_then(Keeping::durable)
            .and_then(|at| at.applied)
            .map(|id| id.index),
        Some(changes.len() as u64),
        "everything applied is kept"
    );
    assert!(*machine.shared().current().state == applied(&changes));
}
