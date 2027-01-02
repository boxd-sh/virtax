//! A worker's program killed in the middle of building a machine.

use super::*;

async fn until(what: &str, done: impl Fn() -> bool) {
    tokio::time::timeout(PATIENCE, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

/// A worker killed while it wakes a machine, once the machine's regions are
/// in the host module and before its record names them, wakes it once it is
/// started again: what the killed one made and never recorded is given up,
/// and the wake does not stop at it.
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_whose_worker_was_killed_while_it_woke_wakes_once_the_worker_is_back() {
    let mut staged = Staged::up(73).await;
    staged.machine("mch-woke-cut", SMALL).await;
    staged.hibernate("mch-woke-cut").await;
    staged
        .until_phase("mch-woke-cut", model::Phase::Hibernated)
        .await;
    let reached = crate::work::cut::arm(crate::work::cut::Cut::RegionsMade, "mch-woke-cut");
    staged.wake("mch-woke-cut").await;
    until("the wake has made the machine's regions", || {
        reached.load(Ordering::SeqCst)
    })
    .await;
    staged.kill_worker();
    staged.start_worker();
    staged
        .until_phase("mch-woke-cut", model::Phase::Running)
        .await;
    assert_eq!(
        staged.memories.wrong(),
        Vec::<String>::new(),
        "its memory came back as saved"
    );
    let mapped = staged.memories.mapped_into("mch-woke-cut");
    assert_eq!(
        mapped.len(),
        1,
        "only the new run's region is in the machine's memory: {mapped:?}"
    );
    staged.down().await;
}
