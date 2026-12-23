use super::{Progress, STALLED, Stalled, at_least_rate};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[tokio::test(start_paused = true)]
async fn a_state_sent_whole_is_given_up_once_no_piece_is_taken_for_the_bound() {
    let progress = Progress::default();
    let started = tokio::time::Instant::now();
    assert_eq!(progress.stalled().await, Stalled::Taken);
    let waited = started.elapsed();
    assert!(waited >= STALLED && waited < STALLED * 2, "{waited:?}");
}

#[tokio::test(start_paused = true)]
async fn a_state_sent_whole_goes_on_while_its_pieces_are_taken_and_waits_for_it_to_be_kept_by_its_size()
 {
    let progress = Arc::new(Progress::default());
    let bytes: u64 = 64 << 20;
    let taking = {
        let progress = Arc::clone(&progress);
        tokio::spawn(async move {
            for _ in 0..64 {
                tokio::time::sleep(STALLED / 2).await;
                progress.taken.fetch_add(1, Ordering::Relaxed);
                progress.bytes.fetch_add(bytes / 64, Ordering::Relaxed);
            }
            progress.whole.store(true, Ordering::Relaxed);
            tokio::time::Instant::now()
        })
    };
    let started = tokio::time::Instant::now();
    let stalled = progress.stalled().await;
    let whole = taking.await.expect("the pieces are taken");
    let waits = STALLED + at_least_rate(bytes);
    assert_eq!(
        stalled,
        Stalled::Kept(waits),
        "a transfer that keeps going is not cut"
    );
    let after = tokio::time::Instant::now() - whole;
    assert!(
        after >= waits && after <= waits + STALLED * 2,
        "once its last piece is taken it waits its size at the least rate: {after:?}"
    );
    assert!(started.elapsed() > STALLED * 30);
}

#[test]
fn a_batch_is_given_seconds_and_its_bytes_at_the_least_rate_never_less_than_openraft_asks() {
    use super::{APPEND_LEAST, append_budget};
    assert_eq!(append_budget(0, Duration::from_millis(187)), APPEND_LEAST);
    let full = append_budget(2 << 20, Duration::from_millis(187));
    assert!(
        full > Duration::from_secs(26) && full < Duration::from_secs(27),
        "{full:?}"
    );
    assert_eq!(
        append_budget(0, Duration::from_secs(60)),
        Duration::from_secs(60),
        "a longer budget from openraft is kept"
    );
}
