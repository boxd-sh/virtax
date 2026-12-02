use openraft::RaftLogReader;
use openraft::entry::RaftEntry;
use openraft::storage::{IOFlushed, RaftLogStorage};
use openraft::type_config::alias::{CommittedLeaderIdOf, EntryOf, LogIdOf};
use openraft::vote::RaftLeaderId;

use super::*;

fn id(index: u64) -> LogIdOf<Types> {
    LogIdOf::<Types>::new(CommittedLeaderIdOf::<Types>::new(1, 7), index)
}

async fn holding(log: &mut Log) -> Vec<u64> {
    log.try_get_log_entries(0..)
        .await
        .expect("read")
        .into_iter()
        .map(|entry| entry.log_id.index)
        .collect()
}

#[tokio::test]
async fn a_purge_past_the_kept_state_is_held_back_to_it() {
    let directory = tempfile::tempdir().expect("a directory");
    let mut log = Log::open(directory.path()).expect("the log opens");
    log.append(
        (1..=10).map(|index| EntryOf::<Types>::new_blank(id(index))),
        IOFlushed::noop(),
    )
    .await
    .expect("appended");
    log.purge(id(4)).await.expect("held back, not failed");
    assert_eq!(
        holding(&mut log).await,
        (1..=10).collect::<Vec<_>>(),
        "nothing is kept yet: nothing goes"
    );
    log.kept().store(6, Ordering::Release);
    log.purge(id(8)).await.expect("held back, not failed");
    assert_eq!(
        holding(&mut log).await,
        (6..=10).collect::<Vec<_>>(),
        "only what the kept state at 5 has applied goes"
    );
    assert_eq!(
        log.get_log_state().await.expect("read").last_purged_log_id,
        Some(id(5))
    );
    log.kept().store(11, Ordering::Release);
    log.purge(id(9)).await.expect("purged");
    assert_eq!(holding(&mut log).await, [10]);
}
