use openraft::entry::RaftEntry;
use openraft::storage::IOFlushed;
use openraft::type_config::alias::CommittedLeaderIdOf;
use openraft::vote::RaftLeaderId;

use super::*;
use crate::proto::{self, change::Change as Kind};
use crate::raft::Proposal;

fn id(index: u64) -> LogIdOf<Types> {
    LogIdOf::<Types>::new(CommittedLeaderIdOf::<Types>::new(1, 7), index)
}

fn joined(index: u64) -> EntryOf<Types> {
    EntryOf::<Types>::new_normal(
        id(index),
        Proposal {
            from: String::from("ctl-0"),
            change: proto::Change {
                change: Some(Kind::Join(proto::JoinNode {
                    name: format!("w{index}"),
                    at: format!("10.0.0.{index}"),
                    kind: proto::NodeKind::Worker as i32,
                    applies: None,
                })),
            }
            .encode_to_vec(),
            trace: None,
        },
    )
}

async fn applied(log: &mut Log, machine: &mut Machine, from: u64, to: u64) {
    log.append((from..=to).map(joined), IOFlushed::noop())
        .await
        .expect("appended");
    log.save_committed(Some(id(to))).await.expect("committed");
    machine
        .apply(tokio_stream::iter(
            (from..=to).map(|index| Ok((joined(index), None))),
        ))
        .await
        .expect("applied");
    machine.keep().expect("kept");
}

fn base_of(path: &std::path::Path) -> Option<u64> {
    Connection::open(path)
        .expect("the state")
        .query_row("SELECT applied FROM replay_base", [], |row| {
            row.get::<_, String>(0)
        })
        .optional()
        .expect("read")
        .and_then(|applied| serde_json::from_str::<Option<LogIdOf<Types>>>(&applied).ok())
        .flatten()
        .map(|id| id.index)
}

#[tokio::test]
async fn the_replay_base_moves_by_its_stride_and_the_log_is_purged_no_further_than_it() {
    let directory = tempfile::tempdir().expect("a directory");
    let state = directory.path().join("state.sqlite");
    let mut log = Log::open(&directory.path().join("log")).expect("the log opens");
    let mut machine = Machine::open(&state, &mut log)
        .await
        .expect("the state opens");
    machine.replay_stride = 10;
    applied(&mut log, &mut machine, 1, 4).await;
    assert_eq!(base_of(&state), Some(4), "the first keep takes the base");
    applied(&mut log, &mut machine, 5, 12).await;
    assert_eq!(
        base_of(&state),
        Some(4),
        "the kept state passed it by less than the stride"
    );
    assert_eq!(
        machine.kept_at.load(Ordering::Acquire),
        5,
        "the log is kept from the base on"
    );
    applied(&mut log, &mut machine, 13, 15).await;
    assert_eq!(
        (base_of(&state), next_of(&state)),
        (Some(4), Some(15)),
        "a stride past the base the kept state becomes the next base, and the base stays"
    );
    assert_eq!(machine.kept_at.load(Ordering::Acquire), 5);
    applied(&mut log, &mut machine, 16, 24).await;
    assert_eq!(
        (base_of(&state), next_of(&state)),
        (Some(4), Some(15)),
        "less than a stride past the next base"
    );
    applied(&mut log, &mut machine, 25, 25).await;
    assert_eq!(
        (base_of(&state), next_of(&state)),
        (Some(15), Some(25)),
        "a stride past the next base it becomes the base, and the kept state the next"
    );
    assert_eq!(machine.kept_at.load(Ordering::Acquire), 16);
    assert_eq!(
        kept_state_of(&state, "replay_base"),
        Some(15),
        "the base keeps the state as it was at the next base"
    );
}

/// The base's own state, by the position of the entries it holds.
fn kept_state_of(path: &std::path::Path, table: &str) -> Option<u64> {
    let state: Vec<u8> = Connection::open(path)
        .expect("the state")
        .query_row(&format!("SELECT state FROM {table}"), [], |row| row.get(0))
        .optional()
        .expect("read")?;
    let state = crate::state::State::decode(&state).expect("a state");
    state
        .table::<crate::state::Members>()
        .in_order()
        .filter_map(|member| match member.node.as_ref()?.kind.as_ref()? {
            proto::learner::Kind::Worker(worker) => worker.name.strip_prefix('w')?.parse().ok(),
            proto::learner::Kind::Ingress(_) => None,
        })
        .max()
}

fn next_of(path: &std::path::Path) -> Option<u64> {
    Connection::open(path)
        .expect("the state")
        .query_row("SELECT applied FROM replay_next", [], |row| {
            row.get::<_, String>(0)
        })
        .optional()
        .expect("read")
        .and_then(|applied| serde_json::from_str::<Option<LogIdOf<Types>>>(&applied).ok())
        .flatten()
        .map(|id| id.index)
}

/// Over a long run of batches of every size, kept after each and the node
/// started again now and then, the log is never let go below a stride of
/// entries after the base once the base has moved twice, nor ever above
/// twice the stride and a batch.
#[tokio::test]
async fn after_the_first_two_moves_the_log_never_holds_fewer_than_the_stride() {
    const STRIDE: u64 = 10;
    let directory = tempfile::tempdir().expect("a directory");
    let state = directory.path().join("state.sqlite");
    let mut log = Log::open(&directory.path().join("log")).expect("the log opens");
    let mut machine = Machine::open(&state, &mut log)
        .await
        .expect("the state opens");
    machine.replay_stride = STRIDE;
    let mut dice = 7u64;
    let mut roll = |sides: u64| {
        dice = dice
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (dice >> 33) % sides
    };
    let (mut last, mut moves, mut base, mut restarts) = (0, 0, None, 0);
    while last < 400 {
        let batch = 1 + roll(7);
        applied(&mut log, &mut machine, last + 1, last + batch).await;
        last += batch;
        if machine.base != base {
            moves += 1;
            base = machine.base;
        }
        let held = last + 1 - machine.kept_at.load(Ordering::Acquire);
        if moves > 2 {
            assert!(
                held >= STRIDE,
                "at {last} the log may be purged to {} entries after the base",
                held
            );
        }
        assert!(
            held <= 2 * STRIDE + 7,
            "at {last} the log holds {held} entries"
        );
        assert_eq!(base_of(&state), machine.base, "the base on disk");
        assert_eq!(next_of(&state), machine.next, "the next base on disk");
        if roll(10) == 0 {
            drop(machine);
            machine = Machine::open(&state, &mut log)
                .await
                .expect("it starts again");
            machine.replay_stride = STRIDE;
            restarts += 1;
            assert_eq!(
                (machine.base, machine.next),
                (base_of(&state), next_of(&state))
            );
        }
    }
    assert!(
        moves > 20 && restarts > 3,
        "{moves} moves, {restarts} restarts"
    );
}

#[tokio::test]
async fn a_build_from_before_reads_the_kept_state_as_ever_and_a_purge_past_the_base_retakes_it() {
    let directory = tempfile::tempdir().expect("a directory");
    let state = directory.path().join("state.sqlite");
    {
        let mut log = Log::open(&directory.path().join("log")).expect("the log opens");
        let mut machine = Machine::open(&state, &mut log)
            .await
            .expect("the state opens");
        machine.replay_stride = 100;
        applied(&mut log, &mut machine, 1, 3).await;
        applied(&mut log, &mut machine, 4, 9).await;
    }
    let (applied_by_old, _, _): (String, String, Vec<u8>) = Connection::open(&state)
        .expect("the state")
        .query_row("SELECT applied, membership, state FROM kept", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .expect("the query of the build before, unchanged");
    let kept: Option<LogIdOf<Types>> = serde_json::from_str(&applied_by_old).expect("json");
    assert_eq!(
        kept.map(|id| id.index),
        Some(9),
        "it reads the kept state, not the base"
    );
    assert_eq!(base_of(&state), Some(3));
    {
        let mut log = Log::open(&directory.path().join("log")).expect("the log opens");
        log.kept().store(100, Ordering::Release);
        log.purge(id(6))
            .await
            .expect("a build from before purges past the base, as it may");
    }
    let mut log = Log::open(&directory.path().join("log")).expect("the log opens");
    let mut machine = Machine::open(&state, &mut log)
        .await
        .expect("it starts again");
    assert_eq!(
        machine.base, None,
        "a base the log no longer follows is dropped"
    );
    machine.replay_stride = 100;
    applied(&mut log, &mut machine, 10, 10).await;
    assert_eq!(
        base_of(&state),
        Some(10),
        "and taken again at the next keep"
    );
}
