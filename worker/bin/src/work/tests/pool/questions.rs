//! The questions a wait asks of the cluster, answered by the worker's real
//! cluster from the agreed state and its own reports on their way, without a
//! view: the same answers its view gives.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn the_questions_a_wait_asks_are_answered_as_the_view_answers_them() {
    crate::probe_log();
    let pool = Pool::up(6).await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    let writer = Arc::clone(&pool.workers[1]);
    let layer = MemoryLayerName::from("mch_questions.0");
    writer
        .grant(&AnyLayer::Memory(layer.clone()))
        .await
        .expect("a place is granted");
    let viewed = |writer: &Real| {
        writer
            .state()
            .memory
            .get(&layer)
            .map(|found| (found.whole, found.here.clone()))
    };
    let asked = |writer: &Real| {
        writer
            .memory_layer(&layer)
            .map(|found| (found.whole, found.here))
    };
    pool.until("the grant is in the worker's view", |_| {
        viewed(&writer).is_some()
    })
    .await;
    assert_eq!(asked(&writer), viewed(&writer));
    let nothing = MemoryLayerName::from("mch_questions.none");
    assert_eq!(writer.memory_layer(&nothing), None);
    assert_eq!(
        writer.point_facts(&PointId::from("pnt_none")),
        writer
            .state()
            .points
            .get(&PointId::from("pnt_none"))
            .map(|_| {
                crate::cluster::PointFacts {
                    taken: false,
                    kept_in_pool: false,
                }
            })
    );
    assert_eq!(writer.placed_where(&MachineId::from("mch_none")), None);
    pool.down().await;
}
