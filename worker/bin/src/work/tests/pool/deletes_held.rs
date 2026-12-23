//! A place held for a delete (told given back, waiting, or ordered deleted
//! and not told deleted) is granted to no one, through the image maker's
//! grant as through any: its delete could take the new writing.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use super::*;
use crate::names::{LayerName, PoolVolumeName};

const LIVE: &str = "dsk-d-live";

#[tokio::test(flavor = "multi_thread")]
async fn a_place_held_for_a_delete_is_not_granted_through_the_makers_hook() {
    let pool = Pool::up(23).await;
    pool.propose(cluster::change::Change::CreateDisk(cluster::CreateDisk {
        id: "dsk-d".into(),
        made: None,
        size: 8 << 30,
        described: None,
        live: LIVE.into(),
        base: "dsk-d-base".into(),
    }))
    .await;
    pool.until("the disk is made", |pool| {
        pool.agreed()
            .table::<virtax_cluster::state::Volumes>()
            .get(&String::from("dsk-d"))
            .is_some()
    })
    .await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    let writer = Arc::clone(&pool.workers[1]);
    let held = Arc::new(std::sync::Mutex::new(crate::state::Places::default()));
    writer.held_for_deletes(Arc::clone(&held));
    let live = AnyLayer::Disk(LayerName::from(LIVE));
    let first = writer.grant(&live).await.expect("a place");
    let segment = writer.state().segment;
    // The next places a grant would take, held for deletes.
    let holding: Vec<(PoolVolumeName, u64)> = (1..=2)
        .map(|step| (first.on.clone(), first.at + step * segment))
        .collect();
    {
        let mut held = held.lock().unwrap();
        for (on, at) in &holding {
            held.insert(on.clone(), *at);
        }
    }
    let hooks = Arc::new(crate::maker::ClusterHooks {
        cluster: Arc::clone(&writer),
        wanted: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        runtime: tokio::runtime::Handle::current(),
        disk: VolumeName::from("dsk-d"),
        meanwhile: None,
        short: std::sync::atomic::AtomicBool::new(false),
        asked_again: std::sync::atomic::AtomicBool::new(false),
        granted: std::sync::Mutex::default(),
    });
    let layer = LayerName::from(LIVE);
    let placed = tokio::task::spawn_blocking(move || hooks.grant(&layer))
        .await
        .expect("joined")
        .expect("a place through the maker's hook");
    assert!(
        !holding.contains(&(placed.on.clone(), placed.at)),
        "{placed:?} is held for a delete: {holding:?}"
    );
    // Let go of, the held place is granted again.
    held.lock().unwrap().0.clear();
    let again = writer.grant(&live).await.expect("a place");
    assert!(
        holding.contains(&(again.on.clone(), again.at)),
        "a place no longer held is granted: {again:?}"
    );
    pool.down().await;
}

/// A worker whose program started again while its storage server was still
/// deleting: the storage server's first word says what it is still deleting,
/// those places are held at once, and an image's grant takes none of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_program_started_again_grants_none_of_what_its_storage_server_still_deletes() {
    let pool = Pool::up(24).await;
    pool.propose(cluster::change::Change::CreateDisk(cluster::CreateDisk {
        id: "dsk-d".into(),
        made: None,
        size: 8 << 30,
        described: None,
        live: LIVE.into(),
        base: "dsk-d-base".into(),
    }))
    .await;
    pool.until("the disk is made", |pool| {
        pool.agreed()
            .table::<virtax_cluster::state::Volumes>()
            .get(&String::from("dsk-d"))
            .is_some()
    })
    .await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    let writer = Arc::clone(&pool.workers[1]);
    let held = Arc::new(std::sync::Mutex::new(crate::state::Places::default()));
    writer.held_for_deletes(Arc::clone(&held));
    let hearing = Arc::new(crate::link::Hearing::holding(Arc::clone(&held)));
    let live = AnyLayer::Disk(LayerName::from(LIVE));
    let first = writer.grant(&live).await.expect("a place");
    let segment = writer.state().segment;
    let deleting: Vec<(PoolVolumeName, u64)> = (1..=2)
        .map(|step| (first.on.clone(), first.at + step * segment))
        .collect();
    let hooks = Arc::new(crate::maker::ClusterHooks {
        cluster: Arc::clone(&writer),
        wanted: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        runtime: tokio::runtime::Handle::current(),
        disk: VolumeName::from("dsk-d"),
        meanwhile: None,
        short: std::sync::atomic::AtomicBool::new(false),
        asked_again: std::sync::atomic::AtomicBool::new(false),
        granted: std::sync::Mutex::default(),
    });
    crate::link::heard_for_test(
        writer.as_ref(),
        &hearing,
        virtax_storage::told::Told::Deleting(virtax_storage::TellDeleting {
            segments: deleting
                .iter()
                .map(|(on, at)| virtax_storage::Segment {
                    on: on.0.clone(),
                    at: *at,
                    r#use: None,
                })
                .collect(),
        }),
    )
    .await;
    let layer = LayerName::from(LIVE);
    let granting = tokio::task::spawn_blocking(move || hooks.grant(&layer));
    let placed = granting.await.expect("joined").expect("a place");
    assert!(
        !deleting.contains(&(placed.on.clone(), placed.at)),
        "{placed:?} is still being deleted: {deleting:?}"
    );
    assert_eq!(
        hearing.take_deleting(),
        deleting,
        "for the deletes to hold until told deleted"
    );
    pool.down().await;
}
