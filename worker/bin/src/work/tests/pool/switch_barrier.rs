//! A switch's place among the worker's reports: proposed only once every
//! report made before it is decided, and no report made after it proposed
//! until it is decided.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use super::*;

fn switch_of_nothing() -> crate::state::Switch {
    crate::state::Switch {
        machine: MachineId::from("mch_none"),
        from: "worker-1".into(),
        to: "worker-0".into(),
        volumes: Vec::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_switch_waits_for_every_report_before_it_and_is_not_proposed_when_they_are_not_decided_in_time()
 {
    crate::probe_log();
    let pool = Pool::up(5).await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    let writer = Arc::clone(&pool.workers[1]);
    let layer = AnyLayer::Memory(MemoryLayerName::from("mch_barrier.0"));
    writer.hold_reports_back(true);
    writer.register(crate::state::Change::Here {
        layer: MemoryLayerName::from("mch_barrier.here.0"),
        on: "worker-1".into(),
    });
    let started = std::time::Instant::now();
    let unproposed = writer
        .switch(switch_of_nothing(), started + Duration::from_millis(300))
        .await;
    assert!(
        matches!(unproposed, Err(crate::cluster::Unswitched::NotProposed(_))),
        "with a report before it held back, the switch is not proposed: {unproposed:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    writer.hold_reports_back(false);
    let before = writer.agreed_reports();
    writer.register(crate::state::Change::Here {
        layer: MemoryLayerName::from("mch_barrier.here.1"),
        on: "worker-1".into(),
    });
    let refused = writer
        .switch(switch_of_nothing(), std::time::Instant::now() + PATIENCE)
        .await;
    assert!(
        matches!(refused, Err(crate::cluster::Unswitched::Refused(_))),
        "a switch of no machine is proposed and refused: {refused:?}"
    );
    assert!(
        writer.agreed_reports() > before,
        "every report before the switch was decided when it was proposed"
    );
    let placed = writer.grant(&layer).await.expect("a place is granted");
    pool.until("a report after the switch is proposed and agreed", |pool| {
        pool.agreed().segments.iter().any(|segment| {
            segment.on == placed.on.0
                && segment.at == placed.at
                && matches!(segment.r#use, Some(cluster::segment::Use::Held(_)))
        })
    })
    .await;
    pool.down().await;
}
