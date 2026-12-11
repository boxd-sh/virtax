//! This build takes in the keeps a released build's node wrote, the way a
//! node does at start, through the takes_in tool. The keeps in
//! cluster/tests/takes-in/*.tar.gz are written by the build named in
//! written-by (cluster/tests/takes-in/make), from the runs of same_state
//! seeds, with part of each run applied and kept and the rest only in its
//! log: one plain, one cut where every kind held as a table has rows, and
//! one with a snapshot set aside.
//! What the start comes to has the rows of every kind the seed's run leaves
//! here, the copy it was given is not changed, a refusal is said in the
//! node's words with each key's length and not the key, and a copy taken
//! while a node writes is taken in.

#![allow(deprecated, reason = "the harness's modules build agreed states whole")]
#![allow(dead_code, reason = "the harness's modules, of which this uses a part")]

#[path = "same_state/adapter.rs"]
mod adapter;
#[path = "same_state/canonical.rs"]
mod canonical;
#[path = "same_state/generator.rs"]
mod generator;
#[path = "../examples/takes_in.rs"]
mod takes_in;

use std::path::{Path, PathBuf};

use takes_in::{FromBase, Starts, Which};
use virtax_cluster::proto;
use virtax_machine::proto as model;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/takes-in")
}

/// SEED, RULES and APPLIED of the fixture `name`, as it was written.
fn written(name: &str) -> (u64, u32, usize) {
    let lines = std::fs::read_to_string(fixture().join("written-by")).expect("written-by");
    let words: Vec<&str> = lines
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .find(|words| words.first() == Some(&name))
        .unwrap_or_else(|| panic!("{name} in written-by"));
    (
        words[3].parse().expect("seed"),
        words[5].parse().expect("rules"),
        words[7].parse().expect("applied"),
    )
}

fn unpacked(name: &str, into: &Path) -> PathBuf {
    let status = std::process::Command::new("tar")
        .arg("-C")
        .arg(into)
        .arg("-xzf")
        .arg(fixture().join(format!("{name}.tar.gz")))
        .status()
        .expect("tar");
    assert!(status.success(), "the keep unpacks");
    into.join("keep")
}

/// The rows of every kind the run of `seed` at `rules` leaves at this build.
fn last_rows(seed: u64, rules: u32) -> std::collections::BTreeMap<&'static str, usize> {
    let mut state = adapter::hold_whole(&generator::start(rules, seed));
    for change in generator::generated(seed, 1_500) {
        adapter::apply(&mut state, change);
    }
    takes_in::rows(&prost::Message::encode_to_vec(&adapter::whole(&state)))
}

/// The first member listed in the kept state, written twice at the end of
/// the state in `column` of `table`: two rows of one key.
fn planted(keep: &Path, table: &str, column: &str) {
    let connection = rusqlite::Connection::open(keep.join("state.sqlite")).expect("opens");
    let kept: Vec<u8> = connection
        .query_row("SELECT state FROM kept", [], |row| row.get(0))
        .expect("a kept state");
    let whole: Vec<u8> = connection
        .query_row(&format!("SELECT {column} FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("a state");
    let members = proto::STATE_FIELDS
        .iter()
        .find(|(name, _)| *name == "members")
        .map(|(_, number)| *number)
        .expect("members");
    let mut left = kept.as_slice();
    let mut member = None;
    while !left.is_empty() {
        let start = kept.len() - left.len();
        let (number, wire) = prost::encoding::decode_key(&mut left).expect("a key");
        prost::encoding::skip_field(wire, number, &mut left, Default::default()).expect("a field");
        if number == members {
            member = Some(kept[start..kept.len() - left.len()].to_vec());
            break;
        }
    }
    let member = member.expect("the kept state has a member");
    let mut twice = whole.clone();
    twice.extend_from_slice(&member);
    twice.extend_from_slice(&member);
    connection
        .execute(&format!("UPDATE {table} SET {column} = ?1"), [&twice])
        .expect("planted");
}

async fn taken(keep: &Path, scratch: &Path, strict: bool) -> takes_in::Report {
    takes_in::take_in(keep, scratch, strict)
        .await
        .expect("read")
}

#[tokio::test(flavor = "current_thread")]
async fn the_keep_of_the_released_build_is_taken_in_with_every_row_of_the_seeds_run() {
    for name in ["keep", "keep-wide"] {
        let (seed, rules, applied) = written(name);
        let directory = tempfile::tempdir().expect("a directory");
        let keep = unpacked(name, directory.path());
        let report = taken(&keep, &directory.path().join("scratch"), true).await;
        assert!(!report.failed, "{name}: {:#?}", report.lines);
        assert_eq!(report.from_base, FromBase::Same, "{name}");
        assert_eq!(
            report.started,
            Some(last_rows(seed, rules)),
            "{name}: {:#?}",
            report.lines
        );
        let changes = generator::generated(seed, 1_500).len();
        assert_eq!(report.replayed as usize, changes - applied, "{name}");
        assert!(report.unchanged, "{name}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn the_wide_keep_holds_rows_of_every_kind_held_as_a_table() {
    let directory = tempfile::tempdir().expect("a directory");
    let keep = unpacked("keep-wide", directory.path());
    let report = taken(&keep, &directory.path().join("scratch"), true).await;
    let kept = &report.rows_of[&Which::Kept];
    let empty: Vec<&&str> = proto::HELD_FIELDS
        .iter()
        .filter(|kind| kept[**kind] == 0)
        .collect();
    assert!(
        empty.is_empty(),
        "kinds held as tables with no row kept: {empty:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn two_rows_of_one_member_planted_in_the_kept_state_are_refused_in_words_with_the_keys_length()
 {
    let directory = tempfile::tempdir().expect("a directory");
    let keep = unpacked("keep", directory.path());
    planted(&keep, "kept", "state");
    let report = taken(&keep, &directory.path().join("scratch"), false).await;
    assert!(report.failed);
    assert!(report.unchanged, "{:#?}", report.lines);
    assert_eq!(
        report.refused,
        [
            "the kept state cannot be read: the state lists rows no table holds: members: two rows of key <a key of 4 bytes>: the kind's key is not what tells its things apart; it is not opened, and a person must look at it"
        ]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_snapshot_set_aside_holds_the_start_up_in_the_nodes_words() {
    let directory = tempfile::tempdir().expect("a directory");
    let keep = unpacked("keep-aside", directory.path());
    let report = taken(&keep, &directory.path().join("scratch"), false).await;
    assert!(
        report.rows_of.contains_key(&Which::Aside),
        "{:#?}",
        report.lines
    );
    assert_eq!(
        report.held_up.as_deref(),
        Some(
            "the cluster applies changes by rules 5, and this node's build applies rules 1 to 4: it applies nothing more until it is given a build that can"
        ),
        "{:#?}",
        report.lines
    );
    assert!(report.failed && report.unchanged);
}

#[tokio::test(flavor = "current_thread")]
async fn on_a_held_keep_a_control_node_does_not_start_and_a_worker_starts_held_up() {
    let directory = tempfile::tempdir().expect("a directory");
    let keep = unpacked("keep-aside", directory.path());
    let report = taken(&keep, &directory.path().join("scratch"), false).await;
    assert_eq!(report.control, Starts::Refuses, "{:#?}", report.lines);
    assert_eq!(report.learner, Starts::OpensHeld, "{:#?}", report.lines);
    assert!(
        report.lines.contains(&String::from(
            "by node kind: a control node does not start; a worker or an ingress node starts held up, and applies no change until a build that can follow it runs"
        )),
        "{:#?}",
        report.lines
    );
}

#[tokio::test(flavor = "current_thread")]
async fn on_a_kept_state_that_does_not_read_no_kind_of_node_starts() {
    let directory = tempfile::tempdir().expect("a directory");
    let keep = unpacked("keep", directory.path());
    planted(&keep, "kept", "state");
    let report = taken(&keep, &directory.path().join("scratch"), false).await;
    assert_eq!(
        (report.control, report.learner),
        (Starts::Refuses, Starts::Refuses)
    );
    assert!(
        report.lines.contains(&String::from(
            "by node kind: a control node does not start; a worker or an ingress node does not start"
        )),
        "{:#?}",
        report.lines
    );
}

#[tokio::test(flavor = "current_thread")]
async fn the_keep_of_a_worker_of_the_released_build_is_taken_in_and_every_kind_of_node_starts() {
    let (seed, rules, applied) = written("keep-worker");
    let directory = tempfile::tempdir().expect("a directory");
    let keep = unpacked("keep-worker", directory.path());
    let report = taken(&keep, &directory.path().join("scratch"), false).await;
    println!("{}", report.lines.join("\n"));
    assert!(!report.failed, "{:#?}", report.lines);
    assert_eq!(report.from_base, FromBase::Same, "{:#?}", report.lines);
    assert_eq!(
        report.started,
        Some(last_rows(seed, rules)),
        "{:#?}",
        report.lines
    );
    let changes = generator::generated(seed, 1_500).len();
    assert_eq!(report.replayed as usize, changes - applied);
    assert_eq!(
        (report.control, report.learner),
        (Starts::Opens, Starts::Opens)
    );
    assert!(
        report.lines.contains(&String::from(
            "by node kind: a control node starts; a worker or an ingress node starts"
        )),
        "{:#?}",
        report.lines
    );
    assert!(report.unchanged);
}

#[tokio::test(flavor = "current_thread")]
async fn a_snapshot_set_aside_with_two_rows_of_one_key_is_said_with_the_keys_length() {
    let directory = tempfile::tempdir().expect("a directory");
    let keep = unpacked("keep-aside", directory.path());
    planted(&keep, "set_aside", "snapshot");
    let report = taken(&keep, &directory.path().join("scratch"), false).await;
    println!("{}", report.lines.join("\n"));
    assert_eq!(
        report.held_up.as_deref(),
        Some(
            "the snapshot: the state lists rows no table holds: members: two rows of key <a key of 4 bytes>: the kind's key is not what tells its things apart"
        ),
        "{:#?}",
        report.lines
    );
    assert!(report.failed && report.unchanged);
}

/// A node holds its log back from a purge past its replay base (Log's
/// held_back, to purge_bound), so no node's own code makes a keep whose log
/// lacks entries after its base: the base is moved back by hand, below the
/// first entry the log holds.
#[tokio::test(flavor = "current_thread")]
async fn a_log_without_every_entry_after_the_replay_base_is_said_and_fails_only_when_strict() {
    let (seed, rules, _) = written("keep");
    let directory = tempfile::tempdir().expect("a directory");
    let keep = unpacked("keep", directory.path());
    let connection = rusqlite::Connection::open(keep.join("state.sqlite")).expect("opens");
    let applied: String = connection
        .query_row("SELECT applied FROM replay_base", [], |row| row.get(0))
        .expect("a replay base");
    let mut moved: serde_json::Value = serde_json::from_str(&applied).expect("a log id");
    moved["index"] = serde_json::Value::from(0u64);
    connection
        .execute("UPDATE replay_base SET applied = ?1", [moved.to_string()])
        .expect("moved");
    drop(connection);
    let report = taken(&keep, &directory.path().join("scratch"), false).await;
    assert_eq!(report.from_base, FromBase::NotDone);
    assert!(
        report.lines.contains(&String::from(
            "replay from the base: NOT DONE: the log (purged to None) does not hold every entry from the replay base at 0 to the kept state at 1201"
        )),
        "{:#?}",
        report.lines
    );
    assert!(!report.failed, "{:#?}", report.lines);
    assert_eq!(report.started, Some(last_rows(seed, rules)));
    let strict = taken(&keep, &directory.path().join("strict"), true).await;
    assert!(strict.failed);
}

/// A node that keeps writing: its own `Log` and `Machine`, given the changes
/// of a seed's run in batches, keeping as a node keeps, until told to stop.
fn writer(
    at: PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> std::thread::JoinHandle<u64> {
    use openraft::entry::RaftEntry;
    use openraft::storage::{IOFlushed, RaftLogStorage, RaftStateMachine};
    use openraft::type_config::alias::{CommittedLeaderIdOf, EntryOf, LogIdOf, SnapshotMetaOf};
    use openraft::vote::RaftLeaderId;
    use virtax_cluster::raft::{Log, Machine, Proposal, Types};
    let id = |index: u64| LogIdOf::<Types>::new(CommittedLeaderIdOf::<Types>::new(1, 7), index);
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime")
            .block_on(async move {
                let mut log = Log::open(&at.join("log")).expect("the log");
                let mut machine = Machine::open(&at.join("state.sqlite"), &mut log)
                    .await
                    .expect("the state");
                let meta = SnapshotMetaOf::<Types> {
                    last_log_id: Some(id(1)),
                    last_membership: Default::default(),
                };
                machine
                    .install_snapshot(&meta, generator::start(4, 7))
                    .await
                    .expect("installed");
                let mut index = 1;
                for batch in generator::generated(7, 1_500).chunks(20).cycle() {
                    if stop.load(std::sync::atomic::Ordering::Acquire) {
                        break;
                    }
                    let entries: Vec<_> = batch
                        .iter()
                        .map(|change| {
                            index += 1;
                            EntryOf::<Types>::new_normal(
                                id(index),
                                Proposal {
                                    from: String::from("ctl-0"),
                                    change: prost::Message::encode_to_vec(change),
                                    trace: None,
                                },
                            )
                        })
                        .collect();
                    let last = entries.last().map(|entry| entry.log_id);
                    log.append(entries.clone(), IOFlushed::noop())
                        .await
                        .expect("appended");
                    log.save_committed(last).await.expect("committed");
                    machine
                        .apply(tokio_stream::iter(
                            entries.into_iter().map(|entry| Ok((entry, None))),
                        ))
                        .await
                        .expect("applied");
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                index
            })
    })
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "eight minutes: the end gate runs it with --include-ignored"]
async fn a_copy_taken_while_a_node_writes_and_keeps_is_taken_in_twenty_times() {
    let directory = tempfile::tempdir().expect("a directory");
    let live = directory.path().join("live");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writing = writer(live.clone(), stop.clone());
    while !live.join("state.sqlite").exists() || !live.join("log").exists() {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::thread::sleep(std::time::Duration::from_millis(1_500));
    let mut opened = Vec::new();
    let mut retaken = 0;
    for round in 0..20 {
        let copy = directory.path().join(format!("copy-{round}"));
        let mut taken_again = 0;
        while let Err(error) = takes_in::copy_live(&live, &copy) {
            taken_again += 1;
            assert!(taken_again < 10, "round {round}: {error}");
        }
        retaken += taken_again;
        let report = taken(
            &copy,
            &directory.path().join(format!("scratch-{round}")),
            false,
        )
        .await;
        assert!(!report.failed, "round {round}: {:#?}", report.lines);
        assert!(report.started.is_some(), "round {round}");
        opened.push(report.replayed);
        std::fs::remove_dir_all(&copy).expect("removed");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    stop.store(true, std::sync::atomic::Ordering::Release);
    let written = writing.join().expect("the writer");
    println!(
        "the writer came to {written}; copies taken again as the run sheet says: {retaken}; entries each copy's start replayed: {opened:?}"
    );
    let _ = (std::any::type_name::<model::Size>(), canonical::descriptors);
}
