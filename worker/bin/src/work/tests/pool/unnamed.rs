//! The places the cluster holds by this worker for a live layer that its
//! storage server does not name when it lets the layer go as it is: each way
//! a place gets there is found, and a place the storage server names, one
//! whose give-back is on its way, or one whose grant is being made never is.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use super::*;
use crate::names::{LayerName, PoolVolumeName};

const LIVE: &str = "dsk-u-live";

fn live() -> AnyLayer {
    AnyLayer::Disk(LayerName::from(LIVE))
}

fn held_for(agreed: &virtax_cluster::state::State, place: &(PoolVolumeName, u64)) -> bool {
    agreed.segments().iter().any(|segment| {
        segment.on == place.0.0
            && segment.at == place.1
            && matches!(&segment.r#use, Some(cluster::segment::Use::Held(held))
                if held.by == "worker-1"
                    && matches!(held.layer.as_ref().and_then(|name| name.name.as_ref()),
                        Some(cluster::stored_layer_name::Name::Disk(name)) if name == LIVE))
    })
}

/// The pool on this test's own addresses (`place`), with a disk whose live
/// layer the places are granted to.
async fn up(place: u8) -> (Pool, Arc<crate::real::Real>) {
    let pool = Pool::up(place).await;
    pool.propose(cluster::change::Change::CreateDisk(cluster::CreateDisk {
        id: "dsk-u".into(),
        made: None,
        size: 8 << 30,
        described: None,
        live: LIVE.into(),
        base: "dsk-u-base".into(),
    }))
    .await;
    pool.until("the disk is made", |pool| {
        let agreed = pool.agreed();
        agreed
            .table::<virtax_cluster::state::Makings>()
            .get(&String::from("dsk-u"))
            .is_none()
            && agreed
                .table::<virtax_cluster::state::Volumes>()
                .get(&String::from("dsk-u"))
                .is_some()
    })
    .await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    let writer = Arc::clone(&pool.workers[1]);
    (pool, writer)
}

async fn granted(writer: &crate::real::Real) -> (PoolVolumeName, u64) {
    let placed = writer.grant(&live()).await.expect("a place for the layer");
    (placed.on, placed.at)
}

/// A grant the cluster agreed and the storage server never had (its answer
/// lost with a worker stopped before it was sent), and a place the storage
/// server gave back whose give-back the cluster never had: neither is named,
/// both are found; a place it names is not.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_place_the_storage_server_does_not_name_is_found_and_one_it_names_is_not() {
    let (pool, writer) = up(11).await;
    let named = granted(&writer).await;
    let never_had = granted(&writer).await;
    let given_back_unheard = granted(&writer).await;
    let layer = LayerName::from(LIVE);
    let mut found = writer.unnamed(&layer, std::slice::from_ref(&named));
    found.sort();
    let mut wanted = vec![never_had, given_back_unheard];
    wanted.sort();
    assert_eq!(found, wanted, "the places not named, and only those");
    assert!(
        writer
            .unnamed(&layer, &[named, wanted[0].clone(), wanted[1].clone()])
            .is_empty(),
        "nothing is found when every place is named"
    );
    pool.down().await;
}

/// A place whose give-back is on its way is not found again, so it is never
/// given back twice.
#[tokio::test(flavor = "multi_thread")]
async fn a_place_whose_give_back_is_on_its_way_is_not_found_again() {
    let (pool, writer) = up(12).await;
    let named = granted(&writer).await;
    let unnamed = granted(&writer).await;
    let layer = LayerName::from(LIVE);
    writer.hold_reports_back(true);
    writer.register(Change::GivenBack {
        layer: live(),
        segments: vec![unnamed.clone()],
        by: "worker-1".into(),
    });
    assert!(
        held_for(&pool.agreed(), &unnamed),
        "the give-back is held back"
    );
    assert!(
        writer
            .unnamed(&layer, std::slice::from_ref(&named))
            .is_empty(),
        "a place whose give-back is on its way is not found again"
    );
    writer.hold_reports_back(false);
    pool.until("the give-back is agreed", |pool| {
        !held_for(&pool.agreed(), &unnamed)
    })
    .await;
    pool.down().await;
}

/// A place left unsure that the cluster holds for the layer is found; once
/// given back it is never handed to the storage server, though the agreed
/// state still holds it while the give-back is on its way.
#[tokio::test(flavor = "multi_thread")]
async fn a_place_left_unsure_is_found_and_once_given_back_never_given() {
    let (pool, writer) = up(13).await;
    writer.leave_the_next_grant_unsure();
    writer
        .grant(&live())
        .await
        .expect_err("a grant left unsure is not given");
    let layer = LayerName::from(LIVE);
    let found = writer.unnamed(&layer, &[]);
    let [unsure] = found.as_slice() else {
        panic!("the place left unsure is found: {found:?}");
    };
    assert!(
        held_for(&pool.agreed(), unsure),
        "the cluster holds it for the layer"
    );
    writer.hold_reports_back(true);
    writer.register(Change::GivenBack {
        layer: live(),
        segments: vec![unsure.clone()],
        by: "worker-1".into(),
    });
    assert!(
        held_for(&pool.agreed(), unsure),
        "the give-back is held back"
    );
    let next = granted(&writer).await;
    assert_ne!(
        &next, unsure,
        "a place given back is never given, though the agreed state still holds it"
    );
    writer.hold_reports_back(false);
    pool.until("the give-back is agreed", |pool| {
        !held_for(&pool.agreed(), unsure)
    })
    .await;
    pool.down().await;
}

/// A place whose grant is being made (agreed, not answered yet) is never
/// found, though the agreed state holds it and no one names it.
#[tokio::test(flavor = "multi_thread")]
async fn a_place_whose_grant_is_being_made_is_never_found() {
    let (pool, writer) = up(14).await;
    let held = Arc::new(tokio::sync::Notify::new());
    writer.hold_answers(Some(Arc::clone(&held)));
    let granting = {
        let writer = Arc::clone(&writer);
        tokio::spawn(async move { writer.grant(&live()).await })
    };
    pool.until("the grant is agreed", |pool| {
        pool.agreed().segments().iter().any(|segment| {
            matches!(&segment.r#use, Some(cluster::segment::Use::Held(held))
                if held.by == "worker-1"
                    && matches!(held.layer.as_ref().and_then(|name| name.name.as_ref()),
                        Some(cluster::stored_layer_name::Name::Disk(name)) if name == LIVE))
        })
    })
    .await;
    let layer = LayerName::from(LIVE);
    assert!(
        writer.unnamed(&layer, &[]).is_empty(),
        "a place whose grant is being made is not found"
    );
    writer.hold_answers(None);
    held.notify_one();
    let placed = granting
        .await
        .expect("the task ends")
        .expect("the place is given");
    assert!(held_for(&pool.agreed(), &(placed.on, placed.at)));
    pool.down().await;
}

/// A grant left unsure that the cluster made, and then freed before this
/// worker saw it held: once the agreed state has come past the grant, its
/// place is free again, the lowest, and granted.
#[tokio::test(flavor = "multi_thread")]
async fn a_place_left_unsure_that_the_cluster_made_and_freed_unseen_is_granted_again() {
    let (pool, writer) = up(15).await;
    writer.leave_the_next_grant_unsure();
    writer
        .grant(&live())
        .await
        .expect_err("a grant left unsure is not given");
    // Read from the record, not asked of the worker: asking would have it
    // see the place held, which is what this test must not let it do.
    let agreed = pool.agreed();
    let held: Vec<(PoolVolumeName, u64)> = agreed
        .segments()
        .iter()
        .map(|segment| (PoolVolumeName::from(segment.on.as_str()), segment.at))
        .filter(|place| held_for(&agreed, place))
        .collect();
    let [unsure] = held.as_slice() else {
        panic!("the place left unsure is held for the layer: {held:?}");
    };
    let unsure = unsure.clone();
    writer.register(Change::GivenBack {
        layer: live(),
        segments: vec![unsure.clone()],
        by: "worker-1".into(),
    });
    pool.until("the give-back is agreed", |pool| {
        !held_for(&pool.agreed(), &unsure)
    })
    .await;
    // A place this worker's own give-back on its way names is not granted:
    // its report leaves the reports on their way a moment after it is agreed.
    tokio::time::timeout(Duration::from_secs(10), async {
        while writer.gives_back_on_its_way() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the give-back's report is no more on its way");
    assert_eq!(
        granted(&writer).await,
        unsure,
        "the lowest free place, the one left unsure and freed, is granted again"
    );
    pool.down().await;
}

/// A grant left unsure that the cluster never made: once the agreed state
/// has come past it, its place is kept out of the free places no more.
#[tokio::test(flavor = "multi_thread")]
async fn a_place_left_unsure_that_the_cluster_never_made_is_kept_out_no_more() {
    let (pool, writer) = up(16).await;
    writer.leave_the_next_grant_unsure_and_unmade();
    writer
        .grant(&live())
        .await
        .expect_err("a grant left unsure is not given");
    let layer = LayerName::from(LIVE);
    assert!(
        writer.unnamed(&layer, &[]).is_empty(),
        "the cluster never made it: it holds nothing for the layer"
    );
    // Each later grant is checked against the agreed state as this worker
    // has it, which comes past the change agreed after the one left unsure
    // a moment after that change is answered.
    let mut kept = writer.granted_kept();
    for _ in 0..20 {
        let next = granted(&writer).await;
        assert!(held_for(&pool.agreed(), &next), "a later grant is made");
        kept = writer.granted_kept();
        if kept == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        kept, 0,
        "once the agreed state has come past it, the place left unsure is kept out no more"
    );
    pool.down().await;
}

/// A place left unsure and let go, then granted again to the same layer,
/// is that layer's once: it is not given to it a second time at its next
/// ask as one left unsure that the agreed state now holds for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_place_left_unsure_let_go_and_granted_again_to_its_layer_is_given_once() {
    let (pool, writer) = up(17).await;
    writer.leave_the_next_grant_unsure_and_unmade();
    writer
        .grant(&live())
        .await
        .expect_err("a grant left unsure is not given");
    let mut given = Vec::new();
    for _ in 0..4 {
        given.push(granted(&writer).await);
    }
    let unique: BTreeSet<_> = given.iter().cloned().collect();
    assert_eq!(
        unique.len(),
        given.len(),
        "no place is given twice to the layer: {given:?}"
    );
    pool.down().await;
}

/// A place of the live layer this worker gave back, freed, and given back
/// once more by a word still on its way (as a storage server that took the
/// volume over tells the places of a slot it did not take): granted again
/// to the layer meanwhile, that word would free it under what the storage
/// server writes there next. A place this worker's own give-back on its way
/// names is never granted.
#[tokio::test(flavor = "multi_thread")]
async fn a_place_whose_give_back_is_still_on_its_way_is_never_granted_again() {
    let (pool, writer) = up(18).await;
    let place = granted(&writer).await;
    writer.register(Change::GivenBack {
        layer: live(),
        segments: vec![place.clone()],
        by: "worker-1".into(),
    });
    pool.until("the give-back is agreed", |pool| {
        !held_for(&pool.agreed(), &place)
    })
    .await;
    writer.hold_reports_back(true);
    writer.register(Change::GivenBack {
        layer: live(),
        segments: vec![place.clone()],
        by: "worker-1".into(),
    });
    let next = granted(&writer).await;
    writer.hold_reports_back(false);
    assert_ne!(
        next, place,
        "a place this worker's give-back on its way names is not granted"
    );
    pool.down().await;
}

/// A place left unsure that the cluster holds for the layer, and that the
/// layer never takes (it asks for no more), is given back once it has gone
/// untaken past the bound: its storage server was never told the place, so
/// nothing is written there. Before, it stayed held until the layer went.
#[tokio::test(flavor = "multi_thread")]
async fn a_place_left_unsure_that_its_layer_never_takes_is_given_back() {
    let (pool, writer) = up(29).await;
    writer.give_back_unsure_after(Duration::from_secs(1));
    writer.leave_the_next_grant_unsure();
    writer
        .grant(&live())
        .await
        .expect_err("a grant left unsure is not given");
    let layer = LayerName::from(LIVE);
    let found = writer.unnamed(&layer, &[]);
    let [unsure] = found.as_slice() else {
        panic!("the place left unsure is found: {found:?}");
    };
    let unsure = unsure.clone();
    assert!(
        held_for(&pool.agreed(), &unsure),
        "the cluster holds it for the layer"
    );
    pool.until("the place its layer never took is given back", |pool| {
        !held_for(&pool.agreed(), &unsure)
    })
    .await;
    pool.down().await;
}

/// A place left unsure that the layer asks for within the bound is given at
/// that ask, as before, and never given back after.
#[tokio::test(flavor = "multi_thread")]
async fn a_place_left_unsure_that_its_layer_takes_is_given_and_kept() {
    let (pool, writer) = up(20).await;
    writer.give_back_unsure_after(Duration::from_secs(2));
    writer.leave_the_next_grant_unsure();
    writer
        .grant(&live())
        .await
        .expect_err("a grant left unsure is not given");
    let layer = LayerName::from(LIVE);
    let found = writer.unnamed(&layer, &[]);
    let [unsure] = found.as_slice() else {
        panic!("the place left unsure is found: {found:?}");
    };
    let unsure = unsure.clone();
    let next = granted(&writer).await;
    assert_eq!(next, unsure, "the next ask takes it");
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(
        held_for(&pool.agreed(), &unsure),
        "a place taken is never given back"
    );
    pool.down().await;
}

/// An ask that has found a place left unsure for its layer, held for it by
/// the agreed state, while a give-back of that place by this worker is
/// registered and on its way, is never given the place: applied after, the
/// give-back would free it under what the layer writes there. The ask is
/// given another place.
#[tokio::test(flavor = "multi_thread")]
async fn an_unsure_place_given_back_while_an_ask_takes_it_is_never_given() {
    let (pool, writer) = up(21).await;
    writer.leave_the_next_grant_unsure();
    writer
        .grant(&live())
        .await
        .expect_err("a grant left unsure is not given");
    let layer = LayerName::from(LIVE);
    let found = writer.unnamed(&layer, &[]);
    let [unsure] = found.as_slice() else {
        panic!("the place left unsure is found: {found:?}");
    };
    let unsure = unsure.clone();
    assert!(
        held_for(&pool.agreed(), &unsure),
        "the cluster holds it for the layer"
    );
    let paused = writer.pause_once_an_unsure_place_is_found();
    let asking = {
        let writer = Arc::clone(&writer);
        tokio::spawn(async move { writer.grant(&live()).await })
    };
    pool.until("the ask has found the unsure place", |_| {
        paused.reached.load(std::sync::atomic::Ordering::Acquire)
    })
    .await;
    writer.hold_reports_back(true);
    writer.register(Change::GivenBack {
        layer: live(),
        segments: vec![unsure.clone()],
        by: "worker-1".into(),
    });
    paused.go.add_permits(1);
    let given = asking
        .await
        .expect("the ask ends")
        .expect("the ask is given a place");
    assert_ne!(
        (given.on.clone(), given.at),
        unsure,
        "a place whose give-back is on its way is never given"
    );
    writer.hold_reports_back(false);
    pool.until("the give-back is agreed", |pool| {
        !held_for(&pool.agreed(), &unsure)
    })
    .await;
    pool.down().await;
}

/// A Merged of this worker's own on its way to the record counts as its own
/// report pending of the merged layer, as a Whole does, until it is decided.
#[tokio::test(flavor = "multi_thread")]
async fn a_merged_on_its_way_is_an_own_report_pending_of_its_layer() {
    let (pool, writer) = up(22).await;
    let into = LayerName::from("dsk-u.merged");
    let merged = crate::state::AnyLayer::Disk(into.clone());
    writer.hold_reports_back(true);
    writer.register(Change::Merged {
        run: vec![LayerName::from(LIVE)],
        into,
        places: Vec::new(),
        by: "worker-1".into(),
    });
    assert!(writer.own_report_pending(&merged), "on its way");
    writer.hold_reports_back(false);
    pool.until("decided", |_| !writer.own_report_pending(&merged))
        .await;
    pool.down().await;
}

fn told_merged(into: &LayerName) -> wire::told::Told {
    wire::told::Told::Merged(wire::TellMerged {
        volume: String::from("dsk-u"),
        run: vec![String::from(LIVE)],
        into: into.0.clone(),
        places: Some(wire::Places { places: Vec::new() }),
    })
}

/// A Merged told, and reported, before this worker judges whether to give
/// its merge up holds the give-up back: the merge is judged on its way, and
/// not kept as forgotten.
#[tokio::test(flavor = "multi_thread")]
async fn a_merged_reported_before_its_merge_is_judged_holds_the_give_up_back() {
    let (pool, writer) = up(27).await;
    let heard = crate::link::Hearing::default();
    let into = LayerName::from("dsk-u.merged");
    writer.hold_reports_back(true);
    crate::link::heard_for_test(&*writer, &heard, told_merged(&into)).await;
    assert_eq!(
        heard.give_up_merge_unless(&*writer, &into),
        crate::cluster::MergedFate::Pending,
        "a Merged reported first holds the give-up back"
    );
    assert!(!heard.is_merge_forgotten(&into), "not kept as forgotten");
    writer.hold_reports_back(false);
    pool.down().await;
}

/// A Merged told after this worker gave its merge up is never reported: a
/// worker that ordered a merge forgotten never reports it merged, whatever
/// the server says after, so the record never names a layer the server let
/// go.
#[tokio::test(flavor = "multi_thread")]
async fn a_merged_told_after_its_merge_is_given_up_is_never_reported() {
    let (pool, writer) = up(28).await;
    let heard = crate::link::Hearing::default();
    let into = LayerName::from("dsk-u.merged");
    let merged = crate::state::AnyLayer::Disk(into.clone());
    assert_eq!(
        heard.give_up_merge_unless(&*writer, &into),
        crate::cluster::MergedFate::Neither,
        "nothing of the merge in the record: given up"
    );
    writer.hold_reports_back(true);
    crate::link::heard_for_test(&*writer, &heard, told_merged(&into)).await;
    assert!(
        !writer.own_report_pending(&merged),
        "the Merged told after the give-up is not reported"
    );
    writer.hold_reports_back(false);
    pool.down().await;
}

/// A claim of a merge the record refuses (here of a run no chain names) is
/// said refused once, as a refused Merged is: the worker gives it up and
/// lends nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_claim_the_record_refuses_is_said_refused_once() {
    let (pool, writer) = up(30).await;
    let into = LayerName::from("dsk-u.mclaimed");
    writer.register(Change::Merging {
        run: vec![
            LayerName::from("dsk-u.none-a"),
            LayerName::from("dsk-u.none-b"),
        ],
        into: into.clone(),
        by: "worker-1".into(),
    });
    let refused = tokio::time::timeout(Duration::from_secs(20), async {
        while !writer.merge_refused(&into) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(refused.is_ok(), "the refused claim is said refused");
    assert!(!writer.merge_refused(&into), "said once");
    assert!(
        writer.state().claims.is_empty(),
        "the view shows no claim the record refused"
    );
    pool.down().await;
}
