//! A wake this worker can never make, its processors lacking what the
//! machine's processors were shown: given up at once where the record takes
//! a wake called off (from the fourteenth rules), its state kept whole;
//! below them backed off as any end at a start, never started at every pass.

use super::*;

const LACKS: &str = "leaf 0x7.0 Ecx 0x40 (bit 6)";

fn cannot_show(staged: &Staged) {
    *staged.processes.starts.cannot_show.lock().unwrap() = Some(vec![String::from(LACKS)]);
}

fn starts(staged: &Staged) -> usize {
    staged
        .processes
        .starts
        .asked
        .load(std::sync::atomic::Ordering::SeqCst)
}

#[tokio::test(flavor = "multi_thread")]
async fn from_the_fourteenth_rules_a_wake_this_worker_can_never_make_is_given_up_at_once_its_state_whole()
 {
    let staged = Staged::up(77).await;
    staged.machine("mch-never-wake", SMALL).await;
    staged.hibernate("mch-never-wake").await;
    staged
        .until_phase("mch-never-wake", model::Phase::Hibernated)
        .await;
    let point = staged
        .placed("mch-never-wake")
        .and_then(|placed| placed.from)
        .expect("a hibernated machine is woken from its point");
    cannot_show(&staged);
    let before = starts(&staged);
    staged.wake("mch-never-wake").await;
    let off = tokio::time::timeout(PATIENCE, async {
        loop {
            if let Some(off) = staged.said_called_off("mch-never-wake") {
                return off;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the wake is called off");
    assert_eq!(off.doing(), cluster::Doing::Start);
    assert_eq!(
        off.why,
        format!(
            "this worker can never start the machine: its processors lack what the machine's processors were shown: {LACKS}"
        )
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(starts(&staged) - before, 1, "given up at its first end");
    let placed = staged
        .placed("mch-never-wake")
        .expect("the machine is there");
    assert_eq!(
        (placed.phase(), placed.wanted()),
        (model::Phase::Hibernated, model::Phase::Hibernated),
        "it stays hibernated, wanted so"
    );
    assert_eq!(
        placed.from,
        Some(point),
        "its state is whole, to be woken elsewhere"
    );
    staged.down().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn below_the_fourteenth_rules_a_wake_this_worker_can_never_make_is_backed_off() {
    let staged = Staged::up_applying(13, cluster::Applies { from: 5, to: 13 }).await;
    staged.machine("mch-never-wake-13", SMALL).await;
    staged.hibernate("mch-never-wake-13").await;
    staged
        .until_phase("mch-never-wake-13", model::Phase::Hibernated)
        .await;
    cannot_show(&staged);
    let before = starts(&staged);
    staged.wake("mch-never-wake-13").await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let tried = starts(&staged) - before;
    assert!(
        (1..=8).contains(&tried),
        "{tried} starts in 3 s: backed off, not started at every pass"
    );
    let placed = staged
        .placed("mch-never-wake-13")
        .expect("the machine is there");
    assert_eq!(
        (placed.phase(), placed.wanted()),
        (model::Phase::Hibernated, model::Phase::Running),
        "still wanted woken, as the record keeps it below the fourteenth rules"
    );
    staged.down().await;
}
