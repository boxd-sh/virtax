//! A worker's program killed in the middle of building a machine that moves
//! to it.

use super::*;

/// The worker a machine moves to, killed once the regions for the machine's
/// pages are in the host module and before it kept them as left over, takes
/// the machine when it is asked again: what the killed program made and
/// never recorded is given up, and the arrival does not stop at it.
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_whose_arrival_was_killed_after_its_regions_were_made_arrives_once_asked_again() {
    let mut bench = Bench::up(8, None).await;
    bench.machine("mch-came-cut", "worker-0").await;
    let reached = crate::work::cut::arm(crate::work::cut::Cut::ArrivalRegionsMade, "mch-came-cut");
    bench
        .move_to("mch-came-cut", "worker-1", Hold::Generous)
        .await
        .expect("the move is taken");
    let made = bench
        .patient(async {
            while !reached.load(std::sync::atomic::Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    assert!(
        made.is_ok(),
        "worker-1 made the regions for mch-came-cut's pages"
    );
    bench.kill_and_start_worker(1).await;
    bench
        .until_moved_asking_again("mch-came-cut", "worker-1", Hold::Generous)
        .await;
    let mapped = bench.sides[1].memories.mapped_into("mch-came-cut");
    assert_eq!(
        mapped.len(),
        1,
        "only the region the machine runs over is in its memory on worker-1: {mapped:?}"
    );
    bench.down().await;
}
