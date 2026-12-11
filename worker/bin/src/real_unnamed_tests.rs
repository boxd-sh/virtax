//! What finding a released layer's unnamed places costs while a moving
//! machine is held still, on a state the size of staging's, however many of
//! this worker's own reports are on their way.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use super::*;

const SEGMENTS: u64 = 65_536;
const VOLUMES: usize = 400;

fn stored(layer: &str) -> cluster::StoredLayerName {
    cluster::StoredLayerName {
        name: Some(cluster::stored_layer_name::Name::Disk(layer.into())),
    }
}

fn reported(reported: cluster::reported::Reported) -> cluster::Change {
    cluster::Change {
        change: Some(cluster::change::Change::Reported(cluster::Reported {
            by: "worker-1".into(),
            reported: Some(reported),
            ..Default::default()
        })),
    }
}

/// Two pools of 65,536 segments; 400 live layers, each holding its share of
/// them by worker-1; `pending` of worker-1's own pool reports on their way,
/// grants and give-backs of other layers by turns.
fn staging(pending: usize) -> (virtax_cluster::state::State, Vec<cluster::Change>) {
    let mut places = Vec::new();
    for pool in ["storage-1", "storage-2"] {
        for index in 0..SEGMENTS {
            let at = index * (64 << 20);
            let layer = (index as usize) % (VOLUMES + 1);
            let r#use = match layer {
                VOLUMES => cluster::segment::Use::Free(cluster::segment::Free {}),
                _ => cluster::segment::Use::Held(cluster::segment::Held {
                    by: "worker-1".into(),
                    layer: Some(stored(&format!("lyr_{layer}"))),
                    ..Default::default()
                }),
            };
            places.push(cluster::Segment {
                on: pool.into(),
                at,
                r#use: Some(r#use),
            });
        }
    }
    let own = (0..pending)
        .map(|at| match at % 2 {
            0 => reported(cluster::reported::Reported::Granted(
                cluster::reported::Granted {
                    runs: Vec::new(),
                    granted: Some(cluster::Segment {
                        on: "storage-2".into(),
                        at: (at as u64) << 26,
                        r#use: None,
                    }),
                    to: Some(stored(&format!("lyr_{}", at % VOLUMES))),
                    by: "worker-1".into(),
                    also: Vec::new(),
                },
            )),
            _ => reported(cluster::reported::Reported::GivenBack(
                cluster::reported::GivenBack {
                    runs: Vec::new(),
                    layer: Some(stored(&format!("lyr_{}", at % VOLUMES))),
                    segments: (0..4)
                        .map(|n| cluster::SegmentAt {
                            on: "storage-1".into(),
                            at: ((at as u64) * 4 + n) << 26,
                        })
                        .collect(),
                    node: "worker-1".into(),
                },
            )),
        })
        .collect();
    (
        virtax_cluster::state::State::from_ordered(cluster::State::default(), places),
        own,
    )
}

/// Run with `cargo test --release -p virtax-worker --bin virtax-worker
/// unnamed_cost -- --ignored --nocapture`: prints, for 0, 8, 64 and 500
/// reports on their way, what copying them and one walk of the agreed places
/// take for one released layer (the median of 21 runs).
#[test]
#[ignore = "a measurement, in a release build"]
fn unnamed_cost() {
    let node = NodeName::from("worker-1");
    for pending in [0, 8, 64, 500] {
        let (state, own) = staging(pending);
        let agreed = Arc::new(state);
        let layer = stored("lyr_7");
        let named: Vec<(PoolVolumeName, u64)> = agreed
            .segments()
            .iter()
            .filter(|segment| {
                matches!(&segment.r#use, Some(cluster::segment::Use::Held(held))
                    if held.layer.as_ref() == Some(&layer))
            })
            .skip(1)
            .map(|segment| (PoolVolumeName::from(segment.on.as_str()), segment.at))
            .collect();
        let mut took = Vec::new();
        let mut found = Vec::new();
        for _ in 0..21 {
            let started = std::time::Instant::now();
            let (agreed, own) = (Arc::clone(&agreed), own.clone());
            found = held_unnamed(&agreed, &own, &node, &layer, &named, &BTreeSet::new());
            took.push(started.elapsed());
        }
        took.sort();
        assert_eq!(found.len(), 1, "the one place not named is found");
        println!(
            "unnamed: {} segments, {VOLUMES} live layers, {} named, {pending} own reports on their way: {:.2} ms",
            agreed.segments().len(),
            named.len(),
            took[took.len() / 2].as_secs_f64() * 1000.0
        );
    }
}
