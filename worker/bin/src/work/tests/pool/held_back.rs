//! Grants while this worker's other reports are held back and piled up, as
//! when agreement lags under load: each place is given only once the cluster
//! holds it for this worker, never twice, and a grant costs no more as the
//! reports pile up.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use super::*;

/// How long `grants` grants to `layer` take each, in order.
async fn timed(
    writer: &Arc<crate::real::Real>,
    layer: &AnyLayer,
    grants: usize,
) -> Vec<(Duration, crate::names::PoolVolumeName, u64)> {
    let mut took = Vec::new();
    while took.len() < grants {
        let started = std::time::Instant::now();
        match writer.grant(layer).await {
            Ok(segment) => took.push((started.elapsed(), segment.on, segment.at)),
            Err(crate::state::Refused::PoolFull) => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(why) => panic!("a grant failed: {why}"),
        }
    }
    took
}

fn mean(times: &[Duration]) -> Duration {
    times.iter().sum::<Duration>() / times.len().max(1) as u32
}

#[tokio::test(flavor = "multi_thread")]
async fn grants_while_agreement_is_held_back_never_give_one_place_twice_and_cost_no_more_as_reports_pile_up()
 {
    crate::probe_log();
    const TASKS: usize = 8;
    const EACH: usize = 60;
    const SAMPLE: usize = 40;
    let pool = Pool::up(3).await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    let writer = Arc::clone(&pool.workers[1]);
    let idle = timed(
        &writer,
        &AnyLayer::Memory(MemoryLayerName::from("mch_held.idle")),
        SAMPLE,
    )
    .await;
    let idle: Vec<Duration> = idle.into_iter().map(|(took, _, _)| took).collect();
    writer.hold_reports_back(true);
    for at in 0..crate::real::PILE {
        writer.register(crate::state::Change::Here {
            layer: MemoryLayerName::from(format!("mch_held.here.{at}")),
            on: "worker-1".into(),
        });
    }
    let tasks: Vec<_> = (0..TASKS)
        .map(|task| {
            let (writer, control) = (Arc::clone(&writer), Arc::clone(&pool.control));
            tokio::spawn(async move {
                let layer = AnyLayer::Memory(MemoryLayerName::from(format!("mch_held.{task}")));
                let mut placed = Vec::new();
                let mut took = Vec::new();
                while placed.len() < EACH {
                    let started = std::time::Instant::now();
                    match writer.grant(&layer).await {
                        Ok(segment) => {
                            took.push(started.elapsed());
                            assert!(
                                control.repository().agreed().1.segments.iter().any(|known| known.on == segment.on.0
                                    && known.at == segment.at
                                    && matches!(&known.r#use, Some(cluster::segment::Use::Held(held)) if held.by == "worker-1")),
                                "{}:{} was given before the cluster held it for worker-1",
                                segment.on,
                                segment.at
                            );
                            placed.push((segment.on, segment.at));
                        }
                        Err(crate::state::Refused::PoolFull) => {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                        Err(why) => panic!("a grant failed: {why}"),
                    }
                }
                (placed, took)
            })
        })
        .collect();
    let mut seen = BTreeMap::new();
    let mut piled = Vec::new();
    for (task, running) in tasks.into_iter().enumerate() {
        let (placed, took) = running.await.expect("the task ends");
        piled.extend(took);
        for place in placed {
            if let Some(other) = seen.insert(place.clone(), task) {
                panic!("{place:?} was granted to task {other} and to task {task}");
            }
        }
    }
    assert_eq!(seen.len(), TASKS * EACH);
    let (first, last) = (mean(&piled[..SAMPLE]), mean(&piled[piled.len() - SAMPLE..]));
    println!(
        "virtax-try: a grant, idle: {:?} each; with {} reports held back and {TASKS} asking at once: the first {SAMPLE} {first:?} each, the last {SAMPLE} {last:?}",
        mean(&idle),
        crate::real::PILE
    );
    assert!(
        cfg!(debug_assertions) || last < first * 5 + Duration::from_millis(5),
        "a grant costs more as reports pile up: the first {SAMPLE} took {first:?} each, the last {SAMPLE} {last:?}"
    );
    writer.hold_reports_back(false);
    pool.down().await;
}
