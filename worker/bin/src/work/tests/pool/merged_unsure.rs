//! Where main's places left unsure meet the disk merges of rules 17: a
//! merge's layer is granted through the same asks as any disk layer, and
//! its loan (one place fewer than its run holds) counts the places left
//! unsure for it. A place left unsure for a merge is given at the merge's
//! next ask and kept; one the merge leaves untaken is given back and no
//! longer counts to the loan; and one whose give-back is on its way is
//! never given to the merge.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use super::*;
use crate::names::{LayerName, PoolVolumeName};

const RUN: &str = "dsk-mu-live";
const INTO: &str = "dsk-mu-merged";

fn merged() -> AnyLayer {
    AnyLayer::Disk(LayerName::from(INTO))
}

fn held_for_the_merge(
    agreed: &virtax_cluster::state::State,
    place: &(PoolVolumeName, u64),
) -> bool {
    agreed.segments().iter().any(|segment| {
        segment.on == place.0.0
            && segment.at == place.1
            && matches!(&segment.r#use, Some(cluster::segment::Use::Held(held))
                if held.by == "worker-1"
                    && matches!(held.layer.as_ref().and_then(|name| name.name.as_ref()),
                        Some(cluster::stored_layer_name::Name::Disk(name)) if name == INTO))
    })
}

/// The pool, a disk whose live layer holds four places, and worker-1
/// merging that run into `INTO`: it is lent three places at most.
async fn merging() -> (Pool, Arc<crate::real::Real>) {
    let pool = Pool::up(22).await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    pool.propose(cluster::change::Change::CreateDisk(cluster::CreateDisk {
        id: "dsk-mu".into(),
        made: None,
        size: 8 << 30,
        described: None,
        live: RUN.into(),
        base: "dsk-mu-base".into(),
    }))
    .await;
    pool.until("the disk is made", |pool| {
        pool.agreed()
            .table::<virtax_cluster::state::Volumes>()
            .get(&String::from("dsk-mu"))
            .is_some()
    })
    .await;
    let worker = Arc::clone(&pool.workers[1]);
    let run = [LayerName::from(RUN)];
    for _ in 0..4 {
        worker
            .grant(&AnyLayer::Disk(run[0].clone()))
            .await
            .expect("a place of the run");
    }
    let into = LayerName::from(INTO);
    pool.until("the run's places are agreed", |_| {
        worker.merging(&into, &run) == Ok(3)
    })
    .await;
    (pool, worker)
}

/// The one place left unsure for the merge, as the worker finds it among
/// those held for the merge that no storage server names: all but `given`.
fn left_unsure(
    worker: &crate::real::Real,
    given: &[(PoolVolumeName, u64)],
) -> (PoolVolumeName, u64) {
    let found: Vec<_> = worker
        .unnamed(&LayerName::from(INTO), &[])
        .into_iter()
        .filter(|place| !given.contains(place))
        .collect();
    let [unsure] = found.as_slice() else {
        panic!("the place left unsure for the merge is found: {found:?}, given {given:?}");
    };
    unsure.clone()
}

async fn lent(worker: &crate::real::Real) -> (PoolVolumeName, u64) {
    let placed = worker.grant(&merged()).await.expect("lent");
    (placed.on, placed.at)
}

fn lent_out(refused: Result<crate::state::Placed, crate::state::Refused>) -> bool {
    matches!(
        refused,
        Err(crate::state::Refused::MergeLent { most: 3, .. })
    )
}

/// A merge whose grant is left unsure is given that place at its next ask,
/// within the bound, and keeps it: it counts to the loan once, as given.
#[tokio::test(flavor = "multi_thread")]
async fn a_merge_s_place_left_unsure_is_given_at_its_next_ask_and_counts_once_to_its_loan() {
    let (pool, worker) = merging().await;
    worker.give_back_unsure_after(Duration::from_secs(2));
    let given = vec![lent(&worker).await];
    worker.leave_the_next_grant_unsure();
    worker
        .grant(&merged())
        .await
        .expect_err("a grant left unsure is not given");
    let unsure = left_unsure(&worker, &given);
    let taken = worker
        .grant(&merged())
        .await
        .expect("the next ask is given it");
    assert_eq!(
        (taken.on.clone(), taken.at),
        unsure,
        "the merge's next ask takes it"
    );
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(
        held_for_the_merge(&pool.agreed(), &unsure),
        "a place the merge took is never given back"
    );
    worker.grant(&merged()).await.expect("the third lent");
    assert!(
        lent_out(worker.grant(&merged()).await),
        "three lent: the place left unsure and then taken counts once"
    );
    pool.down().await;
}

/// A place left unsure for a merge counts to its loan while it is held for
/// the merge; once the merge leaves it untaken past the bound it is given
/// back, no longer counts, and the merge is lent another.
#[tokio::test(flavor = "multi_thread")]
async fn a_merge_s_place_left_unsure_and_untaken_is_given_back_and_no_longer_counts_to_its_loan() {
    let (pool, worker) = merging().await;
    worker.give_back_unsure_after(Duration::from_secs(1));
    let given = vec![lent(&worker).await, lent(&worker).await];
    worker.leave_the_next_grant_unsure();
    worker
        .grant(&merged())
        .await
        .expect_err("a grant left unsure is not given");
    let unsure = left_unsure(&worker, &given);
    pool.until("the place the merge never took is given back", |pool| {
        !held_for_the_merge(&pool.agreed(), &unsure)
    })
    .await;
    // The give-back agreed in the pool, the worker's own view of it may lag a
    // moment: the place counts to the loan until it sees it gone. Asked
    // again within the patience, the merge is lent once it no longer does.
    let lent = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match worker.grant(&merged()).await {
                Ok(placed) => return placed,
                Err(crate::state::Refused::MergeLent { .. }) => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(other) => panic!("the merge is lent, or waits for its loan: {other:?}"),
            }
        }
    })
    .await
    .expect("the place given back no longer counts to the loan");
    // Free again, it may be the lowest free place and granted anew: then
    // by a grant of its own, which the cluster agrees.
    let lent = (lent.on, lent.at);
    pool.until("the new grant is agreed for the merge", |pool| {
        held_for_the_merge(&pool.agreed(), &lent)
    })
    .await;
    assert!(lent_out(worker.grant(&merged()).await), "three lent again");
    pool.down().await;
}

/// A merge's ask that has found a place left unsure for it while a
/// give-back of that place is on its way is never given the place: applied
/// after, the give-back would free it under what the merge writes there.
#[tokio::test(flavor = "multi_thread")]
async fn a_merge_s_place_left_unsure_whose_give_back_is_on_its_way_is_never_given_to_it() {
    let (pool, worker) = merging().await;
    worker.leave_the_next_grant_unsure();
    worker
        .grant(&merged())
        .await
        .expect_err("a grant left unsure is not given");
    let unsure = left_unsure(&worker, &[]);
    let paused = worker.pause_once_an_unsure_place_is_found();
    let asking = {
        let worker = Arc::clone(&worker);
        tokio::spawn(async move { worker.grant(&merged()).await })
    };
    pool.until("the merge's ask has found the unsure place", |_| {
        paused.reached.load(std::sync::atomic::Ordering::Acquire)
    })
    .await;
    worker.hold_reports_back(true);
    worker.register(Change::GivenBack {
        layer: merged(),
        segments: vec![unsure.clone()],
        by: "worker-1".into(),
    });
    paused.go.add_permits(1);
    let given = asking
        .await
        .expect("the ask ends")
        .expect("the merge is lent another place");
    assert_ne!(
        (given.on.clone(), given.at),
        unsure,
        "a place whose give-back is on its way is never given to the merge"
    );
    worker.hold_reports_back(false);
    pool.until("the give-back is agreed", |pool| {
        !held_for_the_merge(&pool.agreed(), &unsure)
    })
    .await;
    pool.down().await;
}
