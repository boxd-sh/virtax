//! How long applying a change is held while the state is kept, against the
//! size of the state: the time a keep took on the apply task before the
//! keeper, beside how long an apply takes with and without a keep handed
//! after it. Run it in release:
//!
//! VIRTAX_MEASURE_SHAPES=1x1,10x10,100x100,235x400 cargo test --release -p virtax-cluster --lib held_by_keep -- --ignored --nocapture

use std::time::{Duration, Instant};

use openraft::entry::RaftEntry;
use openraft::storage::IOFlushed;
use openraft::type_config::alias::CommittedLeaderIdOf;
use openraft::vote::RaftLeaderId;

use super::*;
use crate::proto::{self, change::Change as Kind};
use crate::raft::Proposal;

const ROUNDS: u64 = 15;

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
                    name: format!("measured-{index}"),
                    at: format!("10.9.{}.{}", index >> 8 & 255, index & 255),
                    kind: proto::NodeKind::Worker as i32,
                    applies: None,
                })),
            }
            .encode_to_vec(),
            trace: None,
        },
    )
}

fn shapes() -> Vec<(usize, usize)> {
    std::env::var("VIRTAX_MEASURE_SHAPES")
        .unwrap_or_else(|_| String::from("1x1,10x10,100x100,235x400"))
        .split(',')
        .filter_map(|shape| {
            let (history, pool) = shape.trim().split_once('x')?;
            Some((history.parse().ok()?, pool.parse().ok()?))
        })
        .collect()
}

fn median(mut taken: Vec<Duration>) -> Duration {
    taken.sort();
    taken.get(taken.len() / 2).copied().unwrap_or_default()
}

async fn applied(log: &mut Log, machine: &mut Machine, index: u64) -> Duration {
    log.append([joined(index)], IOFlushed::noop())
        .await
        .expect("appended");
    log.save_committed(Some(id(index)))
        .await
        .expect("committed");
    let started = Instant::now();
    machine
        .apply(tokio_stream::iter([Ok((joined(index), None))]))
        .await
        .expect("applied");
    started.elapsed()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, run in release"]
async fn how_long_applying_is_held_while_the_state_is_kept() {
    for (history, pool) in shapes() {
        let directory = tempfile::tempdir().expect("a directory");
        let state = directory.path().join("state.sqlite");
        let mut log = Log::open(&directory.path().join("log")).expect("the log opens");
        let mut machine = Machine::open(&state, &mut log)
            .await
            .expect("the state opens");
        machine.kept.state = crate::apply::measure_tests::generated(history, pool);
        machine.publish();
        machine.keep().expect("kept");
        let bytes = machine.kept_bytes;

        let mut alone = Vec::new();
        let mut on_task = Vec::new();
        let mut index = 1;
        for _ in 0..ROUNDS {
            machine.keep_after_entries = usize::MAX;
            machine.kept_when = Instant::now();
            alone.push(applied(&mut log, &mut machine, index).await);
            index += 1;
            let started = Instant::now();
            machine.keep().expect("kept");
            on_task.push(started.elapsed());
        }

        machine.keep_after_entries = 1;
        let copied = machine.copied;
        let mut beside = Vec::new();
        for _ in 0..ROUNDS {
            beside.push(applied(&mut log, &mut machine, index).await);
            index += 1;
        }
        let worst = beside.iter().max().copied().unwrap_or_default();
        machine.settled().expect("kept");
        println!(
            "virtax-try: {history}x{pool}: state {bytes} bytes; a keep on the apply task (as before) {:?}; an apply alone {:?}; an apply with a keep handed after it {:?} (worst {worst:?}); copies made whole meanwhile {}",
            median(on_task),
            median(alone),
            median(beside),
            machine.copied - copied,
        );
    }
}
