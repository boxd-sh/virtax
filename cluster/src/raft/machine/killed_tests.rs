use std::process::{Command, Stdio};
use std::time::Duration;

use openraft::entry::RaftEntry;
use openraft::storage::IOFlushed;
use openraft::type_config::alias::CommittedLeaderIdOf;
use openraft::vote::RaftLeaderId;

use super::*;
use crate::proto::{self, change::Change as Kind};
use crate::raft::Proposal;

const CHILD: &str = "VIRTAX_KEEP_KILLED_CHILD";
const KILLS: u64 = 16;
const KEYS: usize = 400;

fn id(index: u64) -> LogIdOf<Types> {
    LogIdOf::<Types>::new(CommittedLeaderIdOf::<Types>::new(1, 7), index)
}

fn change(index: u64) -> proto::Change {
    proto::Change {
        change: Some(Kind::Join(proto::JoinNode {
            name: format!("w{index}"),
            at: format!(
                "10.{}.{}.{}",
                index >> 16 & 255,
                index >> 8 & 255,
                index & 255
            ),
            kind: proto::NodeKind::Worker as i32,
            applies: None,
        })),
    }
}

fn joined(index: u64) -> EntryOf<Types> {
    EntryOf::<Types>::new_normal(
        id(index),
        Proposal {
            from: String::from("ctl-0"),
            change: change(index).encode_to_vec(),
            trace: None,
        },
    )
}

/// A state of some megabytes that the changes of the test leave alone, so
/// that every keep takes a while to encode and write.
fn seed() -> State {
    State {
        keys: (0..KEYS)
            .map(|index| proto::KeptKey {
                hash: (0..4096).map(|at| (index + at) as u8).collect(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

/// The states at the positions asked so far: the seed with every change up
/// to each applied.
struct Expected(std::collections::BTreeMap<u64, State>);

impl Expected {
    fn new() -> Self {
        Self(std::collections::BTreeMap::from([(0, seed())]))
    }

    fn at(&mut self, index: u64) -> &State {
        let (from, before) = self
            .0
            .range(..=index)
            .next_back()
            .map(|(from, state)| (*from, state.clone()))
            .expect("the seed is at 0");
        let mut state = before;
        for at in from + 1..=index {
            apply::apply(&mut state, change(at));
        }
        self.0.entry(index).or_insert(state)
    }
}

fn seeded(state: &Path) {
    let connection = Connection::open(state).expect("the state");
    connection
        .execute_batch(
            "CREATE TABLE kept (
                 one INTEGER PRIMARY KEY CHECK (one = 1),
                 applied TEXT NOT NULL,
                 membership TEXT NOT NULL,
                 state BLOB NOT NULL
             );",
        )
        .expect("the table");
    connection
        .execute(
            "INSERT INTO kept (one, applied, membership, state) VALUES (1, ?1, ?2, ?3)",
            params![
                serde_json::to_string(&None::<LogIdOf<Types>>).expect("json"),
                serde_json::to_string(&StoredMembershipOf::<Types>::default()).expect("json"),
                seed().encode_to_vec()
            ],
        )
        .expect("seeded");
}

/// A kept row of `table`: the position it names and its state.
fn row(state: &Path, table: &str) -> Option<(u64, State)> {
    let (applied, kept): (String, Vec<u8>) = Connection::open(state)
        .expect("the state")
        .query_row(&format!("SELECT applied, state FROM {table}"), [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()
        .expect("read")?;
    let applied = serde_json::from_str::<Option<LogIdOf<Types>>>(&applied)
        .expect("a position")
        .map_or(0, |id| id.index);
    Some((applied, State::decode(kept.as_slice()).expect("a state")))
}

#[test]
#[ignore = "run by a_node_killed_at_any_instant_comes_up_at_a_kept_position, in a process of its own"]
fn child_that_applies_until_it_is_killed() {
    let Some(directory) = std::env::var_os(CHILD) else {
        return;
    };
    let directory = std::path::PathBuf::from(directory);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let mut log = Log::open(&directory.join("log")).expect("the log opens");
        let mut machine = Machine::open(&directory.join("state.sqlite"), &mut log)
            .await
            .expect("the state opens");
        machine.keep_after_entries = 1;
        machine.replay_stride = 40;
        let mut next = machine.kept.applied.map_or(1, |id| id.index + 1);
        println!("virtax-try: started at {next}");
        loop {
            let last = next + next % 3;
            log.append((next..=last).map(joined), IOFlushed::noop())
                .await
                .expect("appended");
            log.save_committed(Some(id(last))).await.expect("committed");
            machine
                .apply(tokio_stream::iter(
                    (next..=last).map(|index| Ok((joined(index), None))),
                ))
                .await
                .expect("applied");
            next = last + 1;
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });
}

#[tokio::test]
async fn a_node_killed_at_any_instant_comes_up_at_a_kept_position() {
    let directory = tempfile::tempdir().expect("a directory");
    let state = directory.path().join("state.sqlite");
    seeded(&state);
    let mut furthest = 0;
    let mut expected = Expected::new();
    for kill in 0..KILLS {
        let mut child = Command::new(std::env::current_exe().expect("the test binary"))
            .args([
                "--exact",
                "raft::machine::killed_tests::child_that_applies_until_it_is_killed",
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(CHILD, directory.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("the child runs");
        tokio::time::sleep(Duration::from_millis(400 + kill * 97 % 900)).await;
        child.kill().expect("killed");
        child.wait().expect("ended");

        let (kept, kept_state) = row(&state, "kept").expect("a kept row");
        assert!(
            kept_state == *expected.at(kept),
            "kill {kill}: the kept row is exactly the state at {kept}, the position it names"
        );
        assert!(
            kept >= furthest,
            "kill {kill}: the kept position never goes back"
        );
        if let Some((base, base_state)) = row(&state, "replay_base") {
            assert!(
                base <= kept,
                "kill {kill}: the base lies at or before the kept state"
            );
            assert!(
                base_state == *expected.at(base),
                "kill {kill}: the replay base is exactly the state at {base}"
            );
        }

        let mut log = Log::open(&directory.path().join("log")).expect("the log opens");
        let committed = log
            .read_committed()
            .await
            .expect("read")
            .map_or(0, |id| id.index);
        let machine = Machine::open(&state, &mut log)
            .await
            .expect("the state opens");
        let current = machine.shared().current();
        assert_eq!(
            current.at,
            Position(committed),
            "kill {kill}: it replays to what was committed"
        );
        assert!(
            *current.state == *expected.at(committed),
            "kill {kill}: and comes up with exactly the state there"
        );
        println!(
            "virtax-try: kill {kill}: kept at {kept}, replay base at {:?}, committed {committed}",
            row(&state, "replay_base").map(|(base, _)| base)
        );
        drop(machine);
        drop(log);
        furthest = committed;
    }
    assert!(
        furthest > KILLS,
        "the child got on between kills: {furthest}"
    );
}
