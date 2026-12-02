//! Grants while the cluster's agreement of this worker's reports is held
//! back, as when agreement lags under load.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn grants_while_agreement_is_held_back_never_give_one_place_twice_and_cost_no_more_as_reports_pile_up()
 {
    const TASKS: usize = 8;
    const EACH: usize = 300;
    const SAMPLE: usize = 200;
    let pool = Pool::up(3).await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    let writer = Arc::clone(&pool.workers[1]);
    writer.hold_reports_back(true);
    let took = Arc::new(Mutex::new(Vec::new()));
    let tasks: Vec<_> = (0..TASKS)
        .map(|task| {
            let (writer, took) = (Arc::clone(&writer), Arc::clone(&took));
            tokio::spawn(async move {
                let layer = AnyLayer::Memory(MemoryLayerName::from(format!("mch_held.{task}")));
                let mut placed = Vec::new();
                while placed.len() < EACH {
                    let started = std::time::Instant::now();
                    let granted = writer.grant(&layer).await;
                    took.lock().unwrap().push(started.elapsed());
                    match granted {
                        Ok(segment) => placed.push((segment.on, segment.at)),
                        Err(crate::state::Refused::PoolFull) => {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                        Err(why) => panic!("a grant failed: {why}"),
                    }
                    tokio::task::yield_now().await;
                }
                placed
            })
        })
        .collect();
    let mut seen = BTreeMap::new();
    for (task, running) in tasks.into_iter().enumerate() {
        for place in running.await.expect("the task ends") {
            if let Some(other) = seen.insert(place.clone(), task) {
                panic!("{place:?} was granted to task {other} and to task {task}");
            }
        }
    }
    assert_eq!(seen.len(), TASKS * EACH);
    let pending = pool
        .agreed()
        .segments
        .iter()
        .filter(|segment| {
            seen.contains_key(&(
                crate::names::PoolVolumeName::from(segment.on.as_str()),
                segment.at,
            )) && matches!(
                segment.r#use,
                Some(cluster::segment::Use::Held(_) | cluster::segment::Use::Sealed(_))
            )
        })
        .count();
    assert_eq!(
        pending, 0,
        "no grant was agreed while the reports were held back"
    );
    let took = took.lock().unwrap().clone();
    let mean = |times: &[Duration]| times.iter().sum::<Duration>() / times.len() as u32;
    let (first, last) = (mean(&took[..SAMPLE]), mean(&took[took.len() - SAMPLE..]));
    println!(
        "virtax-try: {} grants with their reports held back, in {} tries; the first {SAMPLE} took {first:?} each, the last {SAMPLE} {last:?}",
        seen.len(),
        took.len()
    );
    assert!(
        cfg!(debug_assertions) || last < first * 5 + Duration::from_millis(5),
        "a grant costs more as reports pile up: the first {SAMPLE} took {first:?} each, the last {SAMPLE} with {} reports waiting {last:?}",
        seen.len()
    );
    writer.hold_reports_back(false);
    pool.until(
        "the cluster agrees every grant once the reports go",
        |pool| {
            pool.agreed()
                .segments
                .iter()
                .filter(|segment| {
                    seen.contains_key(&(
                        crate::names::PoolVolumeName::from(segment.on.as_str()),
                        segment.at,
                    )) && matches!(
                        &segment.r#use,
                        Some(cluster::segment::Use::Held(held)) if held.by == "worker-1"
                    )
                })
                .count()
                == TASKS * EACH
        },
    )
    .await;
    pool.down().await;
}
