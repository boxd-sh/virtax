//! A machine hibernated and woken again and again, its disk never written:
//! the places the worker counts as used follow the record's. Each
//! hibernation's places were granted by this worker, agreed, and freed at
//! the wake before the worker granted again: a grant kept "until the agreed
//! state holds it" was never seen held, and stayed out of the free places
//! for good, one place a round, until the pool was full.

use std::collections::BTreeSet;

use virtax_cluster::proto::segment::Use;

use super::*;

/// The places the record holds or seals.
fn record_used(staged: &Staged) -> BTreeSet<(String, u64)> {
    let agreed = staged.control.repository().agreed().1;
    agreed
        .segments()
        .iter()
        .filter(|segment| matches!(segment.r#use, Some(Use::Held(_) | Use::Sealed(_))))
        .map(|segment| (segment.on.clone(), segment.at))
        .collect()
}

/// The places the worker's view counts as used, by what it counts them for.
fn view_used(staged: &Staged) -> [(&'static str, BTreeSet<(String, u64)>); 4] {
    let view = staged.real.state();
    let of = |placed: &crate::state::Placed| (placed.on.0.clone(), placed.at);
    [
        (
            "layers",
            view.layers
                .values()
                .flat_map(|layer| &layer.segments)
                .map(of)
                .collect(),
        ),
        (
            "memory",
            view.memory
                .values()
                .flat_map(|layer| &layer.segments)
                .map(of)
                .collect(),
        ),
        (
            "points",
            view.points
                .values()
                .flat_map(|point| &point.segments)
                .map(of)
                .collect(),
        ),
        (
            "occupied",
            view.occupied
                .iter()
                .map(|(on, at)| (on.0.clone(), *at))
                .collect(),
        ),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_place_this_worker_granted_and_the_cluster_freed_before_it_granted_again_is_free_again() {
    let staged = Staged::up(15).await;
    let machine = "mch-leak";
    staged.machine(machine, SMALL).await;
    for round in 1..=30 {
        staged.hibernate(machine).await;
        staged.until_phase(machine, model::Phase::Hibernated).await;
        staged.wake(machine).await;
        staged.until_phase(machine, model::Phase::Running).await;
        if round % 5 == 0 {
            let record = record_used(&staged);
            let view = view_used(&staged);
            let said: Vec<String> = view
                .iter()
                .map(|(what, used)| {
                    let beyond: Vec<_> = used.difference(&record).collect();
                    format!(
                        "{what} {} ({} not in the record: {beyond:?})",
                        used.len(),
                        beyond.len()
                    )
                })
                .collect();
            eprintln!(
                "round {round}: record {}; {}; granted kept {}",
                record.len(),
                said.join("; "),
                staged.real.granted_kept()
            );
            for (what, used) in &view {
                assert!(
                    used.is_subset(&record),
                    "the view counts {what} places the record does not hold"
                );
            }
            assert!(
                staged.real.granted_kept() <= 2,
                "the worker keeps {} places out of the free ones as its own grants, after {round} rounds",
                staged.real.granted_kept()
            );
        }
    }
    staged.down().await;
}

/// Issue 3053's second leak, as the judge: more hibernations than the pool
/// has places (256), the disk never written. Every one ends, and the places
/// the worker keeps as its own grants stay level.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "three hundred hibernations: the judge of the grants kept, run by hand"]
async fn more_hibernations_than_the_pool_has_places_all_end() {
    let staged = Staged::up(16).await;
    let machine = "mch-leak-all";
    staged.machine(machine, SMALL).await;
    let places = POOL / (64 << 20);
    for round in 1..=places + 44 {
        staged.hibernate(machine).await;
        staged.until_phase(machine, model::Phase::Hibernated).await;
        staged.wake(machine).await;
        staged.until_phase(machine, model::Phase::Running).await;
        assert!(
            staged.real.granted_kept() <= 2,
            "the worker keeps {} places as its own grants after {round} rounds",
            staged.real.granted_kept()
        );
    }
    staged.down().await;
}
