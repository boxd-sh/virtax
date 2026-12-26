use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use openraft::metrics::SerdeInstant;
use openraft::{Membership, RaftMetrics, StoredMembership};

use super::{LEASED_FOR, leased};
use crate::raft::Types;

fn of_voters(voters: &[u64], answered: Option<Duration>) -> RaftMetrics<Types> {
    let mut metrics = RaftMetrics::<Types>::new_initial(voters[0]);
    let voters: BTreeSet<u64> = voters.iter().copied().collect();
    metrics.membership_config = Arc::new(StoredMembership::new(
        None,
        Membership::new_with_defaults(vec![voters], []),
    ));
    metrics.last_quorum_acked = answered.map(|ago| {
        use openraft::Instant as _;
        SerdeInstant::new(openraft::TokioInstant::now() - ago)
    });
    metrics
}

#[test]
fn a_leader_answers_from_its_state_only_while_a_majority_answered_it_lately() {
    assert!(leased(&of_voters(&[1], None)), "the only control node");
    assert!(leased(&of_voters(
        &[1, 2, 3],
        Some(Duration::from_millis(250))
    )));
    assert!(
        !leased(&of_voters(
            &[1, 2, 3],
            Some(LEASED_FOR + Duration::from_millis(1))
        )),
        "a leader cut off from the others for longer"
    );
    assert!(
        !leased(&of_voters(&[1, 2, 3], None)),
        "a leader no majority has answered yet"
    );
}

/// What the metrics' look costs a report answered from the state, as it was
/// (a copy of the metrics) and as it is (read in place, and the lease), at
/// three control nodes. Ignored: run in a release build,
///
///   cargo test --release -p virtax-cluster --lib leased_tests -- --ignored --nocapture
#[test]
#[ignore = "a bench: run it in a release build"]
fn perf_the_metrics_look_of_an_unchanged_report() {
    use std::time::Instant;
    let mut metrics = of_voters(&[1, 2, 3], Some(Duration::from_millis(100)));
    metrics.replication = Some([(1, None), (2, None), (3, None)].into_iter().collect());
    metrics.heartbeat = Some(
        [1, 2, 3]
            .into_iter()
            .map(|id| {
                use openraft::Instant as _;
                (id, Some(SerdeInstant::new(openraft::TokioInstant::now())))
            })
            .collect(),
    );
    let (_keep, watched) = tokio::sync::watch::channel(metrics);
    const RUNS: u32 = 1_000_000;
    let mut figures = Vec::new();
    for _ in 0..5 {
        let began = Instant::now();
        for _ in 0..RUNS {
            let metrics = watched.borrow().clone();
            std::hint::black_box(
                metrics.last_log_index == metrics.last_applied.map(|applied| applied.index),
            );
        }
        let before = began.elapsed() / RUNS;
        let began = Instant::now();
        for _ in 0..RUNS {
            let metrics = watched.borrow();
            std::hint::black_box((
                metrics.last_log_index == metrics.last_applied.map(|applied| applied.index),
                leased(&metrics),
            ));
        }
        figures.push((before, began.elapsed() / RUNS));
    }
    figures.sort();
    let (before, after) = figures[2];
    println!(
        "PERF metrics_look_ns before={} after={}",
        before.as_nanos(),
        after.as_nanos()
    );
}
