//! What a grant costs with this worker's own changes on their way: grants
//! a second through the worker's own grant, with 0, 100 and 1,000 of its
//! reports held on their way. Run by hand; it prints its figures.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use super::*;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a figure, run by hand: grants a second with own changes on their way"]
async fn grants_a_second_with_own_changes_on_their_way() {
    let pool = Pool::up(19).await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    let writer = Arc::clone(&pool.workers[1]);
    writer.hold_reports_back(true);
    let mut on_the_way = 0;
    for wanted in [0usize, 100, 1000] {
        while on_the_way < wanted {
            writer.register(Change::Pushed {
                layer: crate::names::LayerName::from(format!("dsk-cost-{on_the_way}").as_str()),
                through: 1,
            });
            on_the_way += 1;
        }
        let grants = 200;
        let started = Instant::now();
        for at in 0..grants {
            let layer = AnyLayer::Memory(MemoryLayerName::from(
                format!("mch_cost_{wanted}.{at}").as_str(),
            ));
            writer.grant(&layer).await.expect("a place");
        }
        let took = started.elapsed();
        eprintln!(
            "own changes on their way {wanted:>5}: {grants} grants in {:.3} s, {:.0} a second",
            took.as_secs_f64(),
            f64::from(grants) / took.as_secs_f64()
        );
    }
    writer.hold_reports_back(false);
    pool.down().await;
}
