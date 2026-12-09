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
    let change = proto::Change {
        change: Some(Kind::Join(proto::JoinNode {
            name: format!("w{index}"),
            at: format!("10.0.0.{index}"),
            kind: proto::NodeKind::Worker as i32,
            applies: None,
        })),
    };
    EntryOf::<Types>::new_normal(
        id(index),
        Proposal {
            from: String::from("ctl-0"),
            change: change.encode_to_vec(),
            trace: None,
        },
    )
}

#[tokio::test]
async fn a_change_is_published_and_told_before_the_state_is_kept() {
    let directory = tempfile::tempdir().expect("a directory");
    let mut log = Log::open(&directory.path().join("log")).expect("the log opens");
    let mut machine = Machine::open(&directory.path().join("state.sqlite"), &mut log)
        .await
        .expect("the state opens");
    machine.keep_after_entries = 1;
    let mut told = machine.shared().agreed();
    machine
        .connection
        .lock()
        .expect("the connection")
        .execute_batch("DROP TABLE kept")
        .expect("the table is dropped");
    log.append([joined(1)], IOFlushed::noop())
        .await
        .expect("appended");
    log.save_committed(Some(id(1))).await.expect("committed");
    machine
        .apply(tokio_stream::iter([Ok((joined(1), None))]))
        .await
        .expect("applying never waits for the keep");
    assert_eq!(machine.shared().current().at, Position(1));
    assert_eq!(told.try_recv().expect("the change is told").at, Position(1));
    assert!(
        machine.settled().is_err(),
        "keeping fails without its table"
    );
    assert_eq!(
        machine.kept_at.load(Ordering::Acquire),
        0,
        "the log may be purged only past what was kept"
    );
    log.append([joined(2)], IOFlushed::noop())
        .await
        .expect("appended");
    log.save_committed(Some(id(2))).await.expect("committed");
    assert!(
        machine
            .apply(tokio_stream::iter([Ok((joined(2), None))]))
            .await
            .is_err(),
        "the next apply ends on the failed keep, as a keep that failed in it did before"
    );
}
