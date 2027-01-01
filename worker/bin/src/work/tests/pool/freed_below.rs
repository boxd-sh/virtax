//! A place freed below where a worker's grants have come, within one agreed
//! state, is granted again: a grant never skips a free place, nor says the
//! pool is full while the worker's share has one.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use super::*;
use crate::names::PoolVolumeName;

fn memory(name: &str) -> AnyLayer {
    AnyLayer::Memory(MemoryLayerName::from(format!("mch_freed.{name}").as_str()))
}

/// A place held for a delete is passed by a grant made while the agreed state
/// stays as it is (the grant waits to be proposed); its delete ends; the next
/// grant, under that same agreed state, takes it: the lowest free place.
#[tokio::test(flavor = "multi_thread")]
async fn a_place_whose_delete_ends_while_a_grant_waits_is_granted_next() {
    let pool = Pool::up(31).await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    let writer = Arc::clone(&pool.workers[1]);
    let deleting = Arc::new(std::sync::Mutex::new(crate::state::Places::default()));
    writer.held_for_deletes(Arc::clone(&deleting));
    let first = writer.grant(&memory("first")).await.expect("a place");
    let segment = writer.state().segment;
    // The next place a grant would take, held for its delete.
    let freed: (PoolVolumeName, u64) = (first.on.clone(), first.at + segment);
    deleting.lock().unwrap().insert(freed.0.clone(), freed.1);
    // A grant picks a place past it and waits to be proposed: nothing is
    // agreed meanwhile.
    let gate = Arc::new(tokio::sync::Notify::new());
    writer.hold_grants(Some(Arc::clone(&gate)));
    let picked = writer.picked();
    let waiting = {
        let writer = Arc::clone(&writer);
        tokio::spawn(async move { writer.grant(&memory("waiting")).await })
    };
    let began = Instant::now();
    while writer.picked() == picked {
        assert!(
            began.elapsed() < Duration::from_secs(30),
            "the waiting grant picks a place"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Its delete ends: the place is free again, in the same agreed state.
    deleting.lock().unwrap().0.clear();
    writer.hold_grants(None);
    let next = tokio::spawn({
        let writer = Arc::clone(&writer);
        async move { writer.grant(&memory("next")).await }
    })
    .await
    .expect("the grant does not panic")
    .expect("a place");
    assert_eq!(
        (next.on.clone(), next.at),
        freed,
        "the place freed below is the one granted"
    );
    gate.notify_one();
    let waited = waiting
        .await
        .expect("the waiting grant does not panic")
        .expect("a place");
    assert_ne!((waited.on, waited.at), freed);
    pool.down().await;
}

/// A place the agreed state has free that this worker's own give-back on its
/// way keeps from being granted is passed by a grant made while the agreed
/// state stays as it is; that give-back leaves its way (its outcome forgets
/// it, with no new agreed state); the next grant, under that same agreed
/// state, takes the place: the lowest free place.
#[tokio::test(flavor = "multi_thread")]
async fn a_place_whose_give_back_leaves_its_way_while_a_grant_waits_is_granted_next() {
    let pool = Pool::up(32).await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    let writer = Arc::clone(&pool.workers[1]);
    let layer = memory("given");
    let given = writer.grant(&layer).await.expect("a place");
    let freed: (PoolVolumeName, u64) = (given.on.clone(), given.at);
    writer.register(Change::GivenBack {
        layer: layer.clone(),
        segments: vec![freed.clone()],
        by: "worker-1".into(),
    });
    pool.until("the give-back is agreed", |pool| {
        !pool.agreed().segments().iter().any(|segment| {
            segment.on == freed.0.0
                && segment.at == freed.1
                && matches!(&segment.r#use, Some(cluster::segment::Use::Held(_)))
        })
    })
    .await;
    // Given back again, and held on its way: free in the agreed state, it is
    // kept from being granted while that give-back may still be applied.
    writer.hold_reports_back(true);
    writer.register(Change::GivenBack {
        layer: layer.clone(),
        segments: vec![freed.clone()],
        by: "worker-1".into(),
    });
    // A grant picks a place past it and waits to be proposed: nothing is
    // agreed meanwhile.
    let gate = Arc::new(tokio::sync::Notify::new());
    writer.hold_grants(Some(Arc::clone(&gate)));
    let picked = writer.picked();
    let waiting = {
        let writer = Arc::clone(&writer);
        tokio::spawn(async move { writer.grant(&memory("waiting")).await })
    };
    let began = Instant::now();
    while writer.picked() == picked {
        assert!(
            began.elapsed() < Duration::from_secs(30),
            "the waiting grant picks a place"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // The give-back leaves its way, as its outcome forgets it.
    writer.forget_give_backs_on_their_way();
    writer.hold_grants(None);
    let next = tokio::spawn({
        let writer = Arc::clone(&writer);
        async move { writer.grant(&memory("next")).await }
    })
    .await
    .expect("the grant does not panic")
    .expect("a place");
    assert_eq!(
        (next.on.clone(), next.at),
        freed,
        "the place whose give-back left its way is the one granted"
    );
    gate.notify_one();
    let waited = waiting
        .await
        .expect("the waiting grant does not panic")
        .expect("a place");
    assert_ne!((waited.on, waited.at), freed);
    writer.hold_reports_back(false);
    pool.down().await;
}
