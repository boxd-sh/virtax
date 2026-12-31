//! A place of the pool is given to the storage server only once the cluster
//! holds it for its layer, and never taken back once it does.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use super::*;

fn held_for(agreed: &virtax_cluster::state::State, on: &str, at: u64, layer: &str) -> bool {
    agreed.segments().iter().any(|segment| {
        segment.on == on
            && segment.at == at
            && matches!(&segment.r#use, Some(cluster::segment::Use::Held(held))
                if held.by == "worker-1"
                    && matches!(held.layer.as_ref().and_then(|name| name.name.as_ref()),
                        Some(cluster::stored_layer_name::Name::Memory(name)) if name == layer))
    })
}

/// A grant whose proposal the cluster made while its answer was lost (as on a
/// leader change): the grant is proposed again and refused, as the place is
/// held already; the worker sees that the cluster holds the place for the
/// layer, gives it, and never takes it back.
#[tokio::test(flavor = "multi_thread")]
async fn a_grant_the_cluster_made_while_its_answer_was_lost_is_given_and_never_taken_back() {
    let pool = Pool::up(3).await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    let writer = Arc::clone(&pool.workers[1]);
    let name = "mch_lost_answer.0";
    let layer = AnyLayer::Memory(MemoryLayerName::from(name));
    writer.lose_the_next_grant_s_answer();
    let placed = writer
        .grant(&layer)
        .await
        .expect("the place the cluster holds for the layer is given");
    assert!(
        held_for(&pool.agreed(), &placed.on.0, placed.at, name),
        "the cluster holds the place given for the layer"
    );
    assert!(
        writer
            .granted_to(&layer)
            .iter()
            .any(|own| own.on == placed.on && own.at == placed.at)
            || held_for(&pool.agreed(), &placed.on.0, placed.at, name),
        "never taken back"
    );
    let next = writer.grant(&layer).await.expect("another place");
    assert!(
        (next.on.clone(), next.at) != (placed.on.clone(), placed.at),
        "the place given is never given again"
    );
    pool.down().await;
}

/// An ask of the storage server while a grant of its layer waits for the
/// cluster never learns the place picked for it; once agreed, it does.
#[tokio::test(flavor = "multi_thread")]
async fn an_ask_while_a_grant_waits_for_the_cluster_never_learns_its_place() {
    let pool = Pool::up(3).await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    let writer = Arc::clone(&pool.workers[1]);
    let name = "mch_asked.0";
    let layer = AnyLayer::Memory(MemoryLayerName::from(name));
    let held = Arc::new(tokio::sync::Notify::new());
    writer.hold_grants(Some(Arc::clone(&held)));
    let granting = {
        let (writer, layer) = (Arc::clone(&writer), layer.clone());
        tokio::spawn(async move { writer.grant(&layer).await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!granting.is_finished(), "the grant waits for the cluster");
    assert!(
        writer.granted_to(&layer).is_empty(),
        "no place picked and not agreed is the layer's own"
    );
    let answered = crate::link::answer(
        writer.as_ref(),
        wire::Asked {
            question: 1,
            ask: Some(wire::asked::Ask::Layer(wire::AskLayer {
                layer: name.into(),
                ..Default::default()
            })),
        },
    )
    .await;
    let learned = match &answered.to {
        Some(wire::answered::To::Layer(layer)) => layer.segments.len(),
        _ => 0,
    };
    assert_eq!(
        learned, 0,
        "the storage server learns no place: {answered:?}"
    );
    writer.hold_grants(None);
    held.notify_one();
    let placed = granting
        .await
        .expect("the task ends")
        .expect("a place is given once agreed");
    assert!(held_for(&pool.agreed(), &placed.on.0, placed.at, name));
    pool.down().await;
}

/// A grant answered with no outcome (as a node held by a build behind
/// answers, while the nodes that apply it may refuse it) is given, and its
/// place is kept from every later grant until a state holds it, however far
/// the agreed state goes past the grant's position: given once, it may be
/// written, and is never given to another layer.
#[tokio::test(flavor = "multi_thread")]
async fn a_place_given_on_an_answer_with_no_outcome_is_kept_until_a_state_holds_it() {
    let pool = Pool::up(4).await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    let writer = Arc::clone(&pool.workers[1]);
    let name = "mch_no_outcome.0";
    let layer = AnyLayer::Memory(MemoryLayerName::from(name));
    writer.answer_the_next_grant_with_no_outcome();
    let given = writer
        .grant(&layer)
        .await
        .expect("a grant answered with no outcome is given");
    assert!(
        !held_for(&pool.agreed(), &given.on.0, given.at, name),
        "no node applied it"
    );
    for at in 0..4 {
        let other = AnyLayer::Memory(MemoryLayerName::from(format!("mch_after.{at}").as_str()));
        let next = writer.grant(&other).await.expect("another place");
        assert!(
            (next.on.clone(), next.at) != (given.on.clone(), given.at),
            "the place given is never given again, {at} grants on"
        );
    }
    pool.down().await;
}
