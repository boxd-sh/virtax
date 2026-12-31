//! From rules 17: a disk's frozen layers that nothing needs apart are
//! merged, the record takes the merged layer in their place, and once this
//! worker reads them no more their places are let go.

use super::*;
use crate::names::LayerName;

/// Two small frozen layers under the live one of machine `m`'s disk, open
/// here, whole in the pool.
fn two_small_frozen(state: &mut State) {
    // A pool with room for the merged layer.
    state.pools = vec![crate::state::Stretch {
        on: "pool".into(),
        from: 0,
        to: 1 << 40,
    }];
    for (layer, at) in [("m.root.a", 100), ("m.root.b", 102)] {
        state.layers.insert(
            LayerName::from(layer),
            crate::state::Layer {
                is: crate::state::LayerIs::Frozen { whole: true },
                segments: (at..at + 2)
                    .map(|at| crate::state::Placed {
                        on: "pool".into(),
                        at,
                        by: "worker-0".into(),
                    })
                    .collect(),
            },
        );
    }
    let volume = state
        .volumes
        .get_mut(&VolumeName::from("m.root"))
        .expect("the machine's disk");
    volume
        .frozen
        .extend([LayerName::from("m.root.a"), LayerName::from("m.root.b")]);
}

async fn eventually(what: &str, done: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

#[tokio::test]
async fn two_small_frozen_layers_of_a_running_disk_are_merged_taken_by_the_record_and_let_go() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        here.lock().unwrap().merges = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    bench.local.change(two_small_frozen).unwrap();
    eventually("a merge is ordered", || {
        !bench.here.lock().unwrap().merged.is_empty()
    })
    .await;
    let (volume, run, into) = bench.here.lock().unwrap().merged[0].clone();
    assert_eq!(volume, "m.root");
    assert_eq!(run, ["m.root.a", "m.root.b"], "the run, bottom to top");
    assert_eq!(
        into,
        crate::work::disk_merges::into_of(
            &VolumeName::from("m.root"),
            &[LayerName::from("m.root.a"), LayerName::from("m.root.b")]
        )
        .0,
        "named from the run"
    );
    let local = &bench.local;
    eventually(
        "the record takes the merged layer in the run's place",
        || {
            local.state().volumes[&VolumeName::from("m.root")].frozen
                == [LayerName::from(into.as_str())]
        },
    )
    .await;
    eventually("the merged layer is put in the run's place here", || {
        bench
            .here
            .lock()
            .unwrap()
            .replaced
            .contains(&(volume.clone(), into.clone()))
    })
    .await;
    eventually(
        "the run is let go of once this worker reads it no more",
        || {
            let state = local.state();
            state.replaced.is_empty()
                && !state.layers.contains_key(&LayerName::from("m.root.a"))
                && !state.layers.contains_key(&LayerName::from("m.root.b"))
        },
    )
    .await;
    eventually(
        "the merged layer is lent no more once the record took it",
        || local.state().merging.is_empty(),
    )
    .await;
    assert_eq!(
        bench.here.lock().unwrap().merged.len(),
        1,
        "one merge, ordered once"
    );
    bench.end().await;
}

#[tokio::test]
async fn a_merge_ordered_is_lent_one_place_fewer_than_its_run_gives_back_until_it_is_over() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        let mut here = here.lock().unwrap();
        here.merges = true;
        here.holds_merges = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    bench.local.change(two_small_frozen).unwrap();
    eventually("a merge is ordered", || {
        !bench.here.lock().unwrap().merged.is_empty()
    })
    .await;
    let into = LayerName::from(bench.here.lock().unwrap().merged[0].2.as_str());
    let state = bench.local.state();
    assert_eq!(
        state.merging.get(&into),
        Some(&3),
        "the run's four places, less one"
    );
    assert!(
        state.layers.contains_key(&into),
        "the merged layer is made, to be granted its places"
    );
    let merged = crate::state::AnyLayer::Disk(into.clone());
    bench
        .local
        .change(|state| {
            for _ in 0..3 {
                state.grant(&merged, &"worker-0".into()).expect("lent");
            }
            assert!(
                matches!(
                    state.grant(&merged, &"worker-0".into()),
                    Err(crate::state::Refused::MergeLent { most: 3, .. })
                ),
                "never as many as the run gives back"
            );
        })
        .unwrap();
    bench.end().await;
}

#[tokio::test]
async fn before_rules_17_or_from_a_storage_server_that_does_not_merge_nothing_is_merged() {
    for (rules, merges) in [(16, true), (virtax_cluster::rules::SEVENTEENTH, false)] {
        let bench = Bench::prepared(Silences::default(), |_, local, here| {
            local.at_rules(rules);
            here.lock().unwrap().merges = merges;
        })
        .await;
        bench.create("m", "10.64.0.3").await;
        want(&bench.local, phase_of("m", Phase::Running)).await;
        bench.local.change(two_small_frozen).unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(
            bench.here.lock().unwrap().merged.is_empty(),
            "rules {rules}, merges {merges}: nothing is merged"
        );
        bench.end().await;
    }
}
