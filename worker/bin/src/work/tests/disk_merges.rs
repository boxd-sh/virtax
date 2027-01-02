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
            &"worker-0".into(),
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

fn forgets(bench: &Bench, into: &str) -> bool {
    bench
        .here
        .lock()
        .unwrap()
        .forgotten
        .contains(&wire::AnyLayer {
            kind: Some(wire::any_layer::Kind::Disk(into.to_owned())),
        })
}

fn the_merge() -> (String, Vec<String>, String) {
    let run = [LayerName::from("m.root.a"), LayerName::from("m.root.b")];
    (
        String::from("m.root"),
        run.iter().map(|layer| layer.0.clone()).collect(),
        crate::work::disk_merges::into_of(&"worker-0".into(), &run).0,
    )
}

fn unfinished(volume: &str, run: &[String], into: &str) -> wire::UnfinishedMerge {
    wire::UnfinishedMerge {
        volume: volume.to_owned(),
        run: run.to_vec(),
        into: into.to_owned(),
    }
}

/// A merge the storage server failed is given up by an OrderForget of its
/// layer, its loan ends, and the disk is not merged again a while.
#[tokio::test]
async fn a_merge_the_storage_server_failed_is_forgotten_and_not_ordered_again_at_once() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        let mut here = here.lock().unwrap();
        here.merges = true;
        here.fails_merges = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    bench.local.change(two_small_frozen).unwrap();
    let (_, _, into) = the_merge();
    eventually("the merged layer is forgotten", || forgets(&bench, &into)).await;
    eventually("its loan ends", || bench.local.state().merging.is_empty()).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        bench.here.lock().unwrap().merged.len(),
        1,
        "a failed merge is not ordered again at once"
    );
    bench.end().await;
}

/// A merge the storage server holds unfinished, of the very run the decider
/// wants, is asked again under its own name as a conversation opens: never
/// forgotten.
#[tokio::test]
async fn an_unfinished_merge_of_the_run_wanted_is_asked_again_under_its_name() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        here.lock().unwrap().merges = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    let (volume, run, into) = the_merge();
    let conversations = bench.shared.parts.link.heard.conversations();
    bench.here.lock().unwrap().unfinished = vec![unfinished(&volume, &run, &into)];
    bench.local.change(two_small_frozen).unwrap();
    restart_storage(&bench.here);
    eventually("a new conversation", || {
        bench.shared.parts.link.heard.conversations() > conversations
    })
    .await;
    eventually("the record takes the merged layer", || {
        bench.local.state().volumes[&VolumeName::from("m.root")].frozen
            == [LayerName::from(into.as_str())]
    })
    .await;
    assert!(
        bench
            .here
            .lock()
            .unwrap()
            .merged
            .iter()
            .all(|(_, _, ordered)| *ordered == into),
        "only the merge it holds, under its name"
    );
    assert!(
        !forgets(&bench, &into),
        "a merge asked again is not forgotten"
    );
    bench.end().await;
}

/// A merge the storage server holds unfinished of a run the decider does
/// not want is given up by an OrderForget of its layer.
#[tokio::test]
async fn an_unfinished_merge_of_a_run_not_wanted_is_forgotten() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        let mut here = here.lock().unwrap();
        here.merges = true;
        here.unfinished = vec![unfinished(
            "m.root",
            &[String::from("m.root.x"), String::from("m.root.y")],
            "m.root.unwanted",
        )];
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    eventually("the unwanted merge is forgotten", || {
        forgets(&bench, "m.root.unwanted")
    })
    .await;
    assert!(
        bench.here.lock().unwrap().merged.is_empty(),
        "nothing is asked again"
    );
    bench.end().await;
}

/// This worker's own merge, cut by the storage server starting again, is
/// given again by the link and never forgotten, though the server names it
/// unfinished.
#[tokio::test]
async fn its_own_merge_cut_by_a_restart_is_given_again_and_never_forgotten() {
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
    let (volume, run, into) = the_merge();
    let conversations = bench.shared.parts.link.heard.conversations();
    bench.here.lock().unwrap().unfinished = vec![unfinished(&volume, &run, &into)];
    restart_storage(&bench.here);
    eventually("the merge is given again on the new conversation", || {
        bench.shared.parts.link.heard.conversations() > conversations
            && bench.here.lock().unwrap().merged.len() >= 2
    })
    .await;
    // A tick of the machine's passes, which takes what the new conversation
    // said.
    tokio::time::sleep(crate::work::TICK + Duration::from_secs(1)).await;
    assert!(
        !forgets(&bench, &into),
        "its own merge held is not forgotten"
    );
    bench.here.lock().unwrap().holds_merges = false;
    restart_storage(&bench.here);
    assert!(!forgets(&bench, &into), "its own merge is not forgotten");
    bench.end().await;
}

/// The record took a merge made on worker-1 whose run `copy`, a volume no
/// machine here runs, names; `copy` is open on `open` and held by `held`.
fn read_here_only(state: &mut State, open: Option<&str>, held: Option<&str>) {
    let into = LayerName::from("far.root.merged");
    state.volumes.insert(
        VolumeName::from("copy"),
        crate::state::Volume {
            size: 64 << 20,
            frozen: vec![into.clone()],
            live: Some(LayerName::from("copy.live")),
            open: open.map(crate::names::NodeName::from),
            held: held.map(crate::names::NodeName::from),
            lost: None,
            left: None,
        },
    );
    state.replaced.insert(
        into,
        crate::state::Replaced {
            run: vec![LayerName::from("far.root.a"), LayerName::from("far.root.b")],
            readers: BTreeSet::from(["worker-0".into(), "worker-1".into()]),
        },
    );
}

async fn let_go_by_worker_0(bench: &Bench) {
    eventually("the merged layer is ordered in the run's place", || {
        bench
            .here
            .lock()
            .unwrap()
            .replaced
            .contains(&(String::from("copy"), String::from("far.root.merged")))
    })
    .await;
    eventually(
        "this worker lets the run go, and the row waits for worker-1 only",
        || {
            bench.local.state().replaced[&LayerName::from("far.root.merged")].readers
                == BTreeSet::from(["worker-1".into()])
        },
    )
    .await;
    tokio::time::sleep(crate::work::TICK + Duration::from_secs(1)).await;
    assert_eq!(
        bench
            .here
            .lock()
            .unwrap()
            .replaced
            .iter()
            .filter(|(volume, _)| volume == "copy")
            .count(),
        1,
        "ordered once"
    );
}

/// A worker that only holds a disk it runs no machine of, whose chain names
/// a run merged on another worker, swaps it and lets the run go.
#[tokio::test]
async fn a_disk_held_here_that_no_machine_here_runs_swaps_a_run_merged_elsewhere() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        here.lock().unwrap().merges = true;
    })
    .await;
    bench
        .local
        .change(|state| read_here_only(state, Some("worker-1"), Some("worker-0")))
        .unwrap();
    let_go_by_worker_0(&bench).await;
    bench.end().await;
}

/// A reader the record waits for that has no volume naming the merged
/// layer here orders the swap on one that does, which its storage server
/// answers at once: the record waits for it no more.
#[tokio::test]
async fn a_reader_with_no_volume_here_that_names_the_merge_lets_the_run_go() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        here.lock().unwrap().merges = true;
    })
    .await;
    bench
        .local
        .change(|state| read_here_only(state, Some("worker-1"), None))
        .unwrap();
    let_go_by_worker_0(&bench).await;
    bench.end().await;
}

/// A merge the record refuses is given up by an OrderForget of its layer,
/// its loan ended, and its disk left for MERGE_AGAIN, as after a failure: a
/// refusal that stands (a namer pinned elsewhere) is not a loan and a
/// refusal at every pass.
#[tokio::test]
async fn a_merge_the_record_refuses_is_forgotten_and_its_disk_left_a_while() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        let mut here = here.lock().unwrap();
        here.merges = true;
        here.merges_refused = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    bench.local.change(two_small_frozen).unwrap();
    let (_, _, into) = the_merge();
    eventually("the refused merge is forgotten", || forgets(&bench, &into)).await;
    tokio::time::sleep(crate::work::TICK + Duration::from_secs(1)).await;
    assert_eq!(
        bench.here.lock().unwrap().merged.len(),
        1,
        "not merged again at once"
    );
    assert!(
        bench.local.state().volumes[&VolumeName::from("m.root")].frozen
            == [LayerName::from("m.root.a"), LayerName::from("m.root.b")],
        "the record keeps the run"
    );
    bench.end().await;
}

/// Where the local cluster registered this worker's let-go of `volume`, and
/// its word that it merged into `into`, among what it registered.
fn let_go_and_merged(bench: &Bench, volume: &str, into: &str) -> (Option<usize>, Option<usize>) {
    let registered = bench.local.registered();
    let dropped = registered.iter().position(|change| {
        matches!(change, crate::state::Change::Dropped { volumes, .. }
            if volumes.iter().any(|of| of.0 == volume))
    });
    let merged = registered.iter().position(
        |change| matches!(change, crate::state::Change::Merged { into: of, .. } if of.0 == into),
    );
    (dropped, merged)
}

/// A machine whose disk's merge the storage server holds unfinished: the
/// merge ordered and not answered.
async fn a_merge_held() -> (Bench, String, Vec<String>, String) {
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
    let (volume, run, into) = bench.here.lock().unwrap().merged[0].clone();
    (bench, volume, run, into)
}

async fn told(bench: &Bench, told: wire::told::Told) {
    crate::link::heard_for_test(&*bench.local, &bench.shared.parts.link.heard, told).await;
}

/// The storage server lets a disk go while a merge of it is under way: the
/// word waits, and is said once the merge is answered, after the merge's
/// own word, so that the record takes the merge from the worker that holds
/// the disk.
#[tokio::test]
async fn a_let_go_waits_for_a_merge_under_way_and_follows_its_word() {
    let (bench, volume, run, into) = a_merge_held().await;
    told(
        &bench,
        wire::told::Told::Dropped(wire::TellDropped {
            volume: volume.clone(),
        }),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        let_go_and_merged(&bench, &volume, &into).0,
        None,
        "the let-go waits while the merge is under way"
    );
    told(
        &bench,
        wire::told::Told::Merged(wire::TellMerged {
            volume: volume.clone(),
            run,
            into: into.clone(),
            places: Some(wire::Places { places: Vec::new() }),
        }),
    )
    .await;
    let (dropped, merged) = let_go_and_merged(&bench, &volume, &into);
    assert!(
        matches!((merged, dropped), (Some(merged), Some(dropped)) if merged < dropped),
        "the merge's word, then the let-go: {merged:?}, {dropped:?}"
    );
    bench.end().await;
}

/// A let-go held for a merge is said the moment the record has a start or
/// wake of its machine waiting on another worker: a wake elsewhere waits
/// for no merge.
#[tokio::test]
async fn a_let_go_held_for_a_merge_is_said_at_once_when_a_wake_elsewhere_waits_for_it() {
    let (bench, volume, _, into) = a_merge_held().await;
    told(
        &bench,
        wire::told::Told::Dropped(wire::TellDropped {
            volume: volume.clone(),
        }),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(let_go_and_merged(&bench, &volume, &into).0, None, "held");
    let asked = std::time::Instant::now();
    bench
        .local
        .change(|state| {
            state
                .asked_on
                .insert(MachineId::from("m"), "worker-1".into());
        })
        .unwrap();
    eventually("the let-go is said", || {
        let_go_and_merged(&bench, &volume, &into).0.is_some()
    })
    .await;
    let took = asked.elapsed();
    eprintln!(
        "a let-go held for a merge is said {} ms after a wake elsewhere waits for it",
        took.as_millis()
    );
    assert!(
        took < Duration::from_millis(250),
        "said at once, not at the hold's bound of {:?}: {took:?}",
        crate::link::MERGE_HOLDS_LET_GO
    );
    bench.end().await;
}

/// A let-go held for a merge that is never answered is said at the hold's
/// bound.
#[tokio::test]
async fn a_let_go_held_for_a_merge_never_answered_is_said_at_the_bound() {
    let (bench, volume, _, into) = a_merge_held().await;
    let held = std::time::Instant::now();
    told(
        &bench,
        wire::told::Told::Dropped(wire::TellDropped {
            volume: volume.clone(),
        }),
    )
    .await;
    eventually("the let-go is said", || {
        let_go_and_merged(&bench, &volume, &into).0.is_some()
    })
    .await;
    let took = held.elapsed();
    assert!(
        took >= crate::link::MERGE_HOLDS_LET_GO
            && took < crate::link::MERGE_HOLDS_LET_GO + Duration::from_secs(1),
        "said at the bound of {:?}: {took:?}",
        crate::link::MERGE_HOLDS_LET_GO
    );
    bench.end().await;
}

/// With no merge under way a let-go is said at once, as before.
#[tokio::test]
async fn with_no_merge_under_way_a_let_go_is_said_at_once() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        here.lock().unwrap().merges = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    told(
        &bench,
        wire::told::Told::Dropped(wire::TellDropped {
            volume: String::from("m.root"),
        }),
    )
    .await;
    assert!(
        let_go_and_merged(&bench, "m.root", "none").0.is_some(),
        "said as it is heard"
    );
    bench.end().await;
}

/// A merge the storage server holds unfinished of a disk no machine running
/// here has (moved or let go while the worker or its server was down): given
/// up by an OrderForget of its layer as the conversation opens, never left.
#[tokio::test]
async fn an_unfinished_merge_of_a_disk_no_machine_here_runs_is_forgotten() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        let mut here = here.lock().unwrap();
        here.merges = true;
        here.unfinished = vec![unfinished(
            "gone.root",
            &[String::from("gone.root.a"), String::from("gone.root.b")],
            "gone.root.merged",
        )];
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    eventually("the merge of a disk not run here is forgotten", || {
        forgets(&bench, "gone.root.merged")
    })
    .await;
    assert!(
        bench.here.lock().unwrap().merged.is_empty(),
        "nothing is asked again"
    );
    bench.end().await;
}

/// A merge the storage server holds unfinished of a disk not run here,
/// given up, and then told merged by the server (which finished it before
/// it read the Forget): the Merged is never reported, so the record never
/// names the layer the server lets go.
#[tokio::test]
async fn an_unfinished_merge_given_up_and_then_told_merged_is_never_reported_merged() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        let mut here = here.lock().unwrap();
        here.merges = true;
        here.unfinished = vec![unfinished(
            "gone.root",
            &[String::from("gone.root.a"), String::from("gone.root.b")],
            "gone.root.merged",
        )];
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    eventually("the merge of a disk not run here is forgotten", || {
        forgets(&bench, "gone.root.merged")
    })
    .await;
    told(
        &bench,
        wire::told::Told::Merged(wire::TellMerged {
            volume: String::from("gone.root"),
            run: vec![String::from("gone.root.a"), String::from("gone.root.b")],
            into: String::from("gone.root.merged"),
            places: Some(wire::Places { places: Vec::new() }),
        }),
    )
    .await;
    assert_eq!(
        let_go_and_merged(&bench, "gone.root", "gone.root.merged").1,
        None,
        "a Merged told after the give-up is never reported"
    );
    bench.end().await;
}

/// A merge the storage server holds unfinished of a disk not run here,
/// whose Merged this worker reported and the record has not decided yet: it
/// is neither given up nor left, but judged again once the Merged is
/// decided; only then, not taken, is it forgotten.
#[tokio::test]
async fn an_unfinished_merge_whose_merged_is_on_its_way_is_forgotten_only_once_decided() {
    let into = LayerName::from("gone.root.merged");
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        local.report_pending(crate::state::AnyLayer::Disk(into.clone()), true);
        let mut here = here.lock().unwrap();
        here.merges = true;
        here.unfinished = vec![unfinished(
            "gone.root",
            &[String::from("gone.root.a"), String::from("gone.root.b")],
            "gone.root.merged",
        )];
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    tokio::time::sleep(crate::work::TICK + Duration::from_secs(1)).await;
    assert!(
        !forgets(&bench, "gone.root.merged"),
        "not forgotten while its Merged is on its way"
    );
    bench
        .local
        .report_pending(crate::state::AnyLayer::Disk(into.clone()), false);
    eventually("forgotten once its Merged is decided, not taken", || {
        forgets(&bench, "gone.root.merged")
    })
    .await;
    bench.end().await;
}

/// A reader the record waits for, of a merge whose merged layer no volume
/// names any more (its disk removed before the swap here), lets the run go
/// at once: the row waits for the other reader alone.
#[tokio::test]
async fn a_reader_of_a_merge_no_volume_names_lets_the_run_go_at_once() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        here.lock().unwrap().merges = true;
    })
    .await;
    bench
        .local
        .change(|state| {
            state.replaced.insert(
                LayerName::from("gone.root.merged"),
                crate::state::Replaced {
                    run: vec![
                        LayerName::from("gone.root.a"),
                        LayerName::from("gone.root.b"),
                    ],
                    readers: BTreeSet::from(["worker-0".into(), "worker-1".into()]),
                },
            );
        })
        .unwrap();
    eventually("the row waits for worker-1 alone", || {
        bench.local.state().replaced[&LayerName::from("gone.root.merged")].readers
            == BTreeSet::from(["worker-1".into()])
    })
    .await;
    assert!(
        bench.here.lock().unwrap().replaced.is_empty(),
        "no swap is ordered: no volume names the merged layer"
    );
    bench.end().await;
}

/// A merge the storage server holds unfinished of a disk not run here, its
/// Merged on its way as the pass reads the record, and taken by the record
/// (its report no longer on its way) just before the merge is judged: it is
/// judged taken, from the one read its fate is judged by, and never
/// forgotten, though the pass's own state is older than the taking.
#[tokio::test]
async fn an_unfinished_merge_taken_between_the_passs_read_and_its_judgement_is_never_forgotten() {
    let into = LayerName::from("gone.root.merged");
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        local.report_pending(crate::state::AnyLayer::Disk(into.clone()), true);
        let mut here = here.lock().unwrap();
        here.merges = true;
        here.unfinished = vec![unfinished(
            "gone.root",
            &[String::from("gone.root.a"), String::from("gone.root.b")],
            "gone.root.merged",
        )];
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    // The record takes the merge, and its report leaves this worker's, as
    // the merge is next judged: after the pass read its state.
    let taken = into.clone();
    bench.local.before_fate(move |local| {
        local
            .change(|state| {
                state.volumes.insert(
                    VolumeName::from("gone.root"),
                    crate::state::Volume {
                        size: 1 << 30,
                        frozen: vec![taken.clone()],
                        live: Some(LayerName::from("gone.root.live")),
                        open: None,
                        held: None,
                        lost: None,
                        left: None,
                    },
                );
            })
            .unwrap();
        local.report_pending(crate::state::AnyLayer::Disk(taken), false);
    });
    tokio::time::sleep(crate::work::TICK * 2 + Duration::from_secs(1)).await;
    assert!(
        !forgets(&bench, "gone.root.merged"),
        "a merge the record took is never forgotten"
    );
    bench.end().await;
}

fn claims_of(bench: &Bench, into: &str) -> usize {
    bench
        .local
        .registered()
        .iter()
        .filter(|change| {
            matches!(change, crate::state::Change::Merging { into: of, .. } if of.0 == into)
        })
        .count()
}

fn lets_go(bench: &Bench, into: &str) -> bool {
    bench.local.registered().iter().any(
        |change| matches!(change, crate::state::Change::LetGo { into: of, .. } if of.0 == into),
    )
}

/// A merge is claimed in the record before anything is lent for it or it
/// is ordered: the claim is registered first, of the very run, by this
/// worker, and the record's claim ends once it takes the merge.
#[tokio::test]
async fn a_merge_is_claimed_before_it_is_lent_or_ordered_and_its_claim_ends_when_taken() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        here.lock().unwrap().merges = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    bench.local.change(two_small_frozen).unwrap();
    let (_, run, into) = the_merge();
    eventually("the record takes the merged layer", || {
        bench.local.state().volumes[&VolumeName::from("m.root")].frozen
            == [LayerName::from(into.as_str())]
    })
    .await;
    let registered = bench.local.registered();
    let claimed = registered.iter().position(|change| {
        matches!(change, crate::state::Change::Merging { into: of, run: claimed, by }
            if of.0 == into && claimed.iter().map(|layer| layer.0.as_str()).eq(run.iter().map(String::as_str)) && by.0 == "worker-0")
    });
    let merged = registered.iter().position(
        |change| matches!(change, crate::state::Change::Merged { into: of, .. } if of.0 == into),
    );
    assert!(
        matches!((claimed, merged), (Some(claimed), Some(merged)) if claimed < merged),
        "claimed, then merged: {claimed:?}, {merged:?}"
    );
    assert!(
        bench.local.state().claims.is_empty(),
        "the claim ends as the record takes the merge"
    );
    bench.end().await;
}

/// A claim the record refuses (another worker claimed a layer of the run)
/// lends nothing and orders no merge, and is not asked again at once.
#[tokio::test]
async fn a_claim_the_record_refuses_lends_nothing_orders_nothing_and_waits() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        here.lock().unwrap().merges = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    bench
        .local
        .change(|state| {
            two_small_frozen(state);
            state.claims.insert(
                LayerName::from("m.root.melsewhere"),
                crate::state::Claim {
                    run: vec![LayerName::from("m.root.a"), LayerName::from("m.root.b")],
                    by: "worker-1".into(),
                },
            );
        })
        .unwrap();
    let (_, _, into) = the_merge();
    eventually("the merge is claimed", || claims_of(&bench, &into) == 1).await;
    tokio::time::sleep(crate::work::TICK * 2 + Duration::from_secs(1)).await;
    assert!(
        bench.here.lock().unwrap().merged.is_empty(),
        "no merge is ordered under a claim refused"
    );
    assert!(
        bench.local.state().merging.is_empty(),
        "nothing is lent under a claim refused"
    );
    assert_eq!(claims_of(&bench, &into), 1, "not claimed again at once");
    bench.end().await;
}

/// A merge given up (here the storage server failed it) lets its claim go
/// in the record, with its layer forgotten.
#[tokio::test]
async fn a_merge_given_up_lets_its_claim_go() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        let mut here = here.lock().unwrap();
        here.merges = true;
        here.fails_merges = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    bench.local.change(two_small_frozen).unwrap();
    let (_, _, into) = the_merge();
    eventually("the merged layer is forgotten", || forgets(&bench, &into)).await;
    eventually("the claim is let go", || lets_go(&bench, &into)).await;
    assert!(
        bench.local.state().claims.is_empty(),
        "the record keeps no claim of a merge given up"
    );
    bench.end().await;
}

/// This worker's claim kept in the record with nothing here under it (as
/// after a start of the worker once the claim was taken), of the very run
/// its disk's merge wants: taken up, lent and ordered under it, not claimed
/// again.
#[tokio::test]
async fn a_claim_of_this_worker_kept_in_the_record_is_taken_up_as_it_is() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        here.lock().unwrap().merges = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    let (_, run, into) = the_merge();
    bench
        .local
        .change(|state| {
            two_small_frozen(state);
            state.claims.insert(
                LayerName::from(into.as_str()),
                crate::state::Claim {
                    run: run
                        .iter()
                        .map(|layer| LayerName::from(layer.as_str()))
                        .collect(),
                    by: "worker-0".into(),
                },
            );
        })
        .unwrap();
    eventually("the record takes the merged layer", || {
        bench.local.state().volumes[&VolumeName::from("m.root")].frozen
            == [LayerName::from(into.as_str())]
    })
    .await;
    assert_eq!(claims_of(&bench, &into), 0, "not claimed again");
    bench.end().await;
}

/// A claim of this worker's in the record that nothing here takes up (no
/// merge of it under way, none the storage server holds unfinished): given
/// up by a let-go once CLAIM_LEFT has passed, so that no run stays claimed
/// by a worker that forgot it.
#[tokio::test]
async fn a_claim_of_this_worker_that_nothing_here_takes_up_is_given_up() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        here.lock().unwrap().merges = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    let into = LayerName::from("gone.root.mforgotten");
    bench
        .local
        .change(|state| {
            state.claims.insert(
                into.clone(),
                crate::state::Claim {
                    run: vec![
                        LayerName::from("gone.root.a"),
                        LayerName::from("gone.root.b"),
                    ],
                    by: "worker-0".into(),
                },
            );
        })
        .unwrap();
    tokio::time::sleep(crate::work::TICK).await;
    assert!(
        !lets_go(&bench, &into.0),
        "kept a while: a pass may take it up"
    );
    tokio::time::timeout(crate::work::CLAIM_LEFT + crate::work::TICK * 3, async {
        while !lets_go(&bench, &into.0) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the claim nothing takes up is let go");
    assert!(
        bench.local.state().claims.is_empty(),
        "the record keeps it no more"
    );
    // The let-go is registered before the Forget is ordered.
    eventually("its layer is forgotten", || forgets(&bench, &into.0)).await;
    bench.end().await;
}

/// A claim the record never shows, nor refuses (it ended the claim, as it
/// does once its worker has no namer of the run any more): given up once
/// CLAIM_LEFT has passed, nothing lent and no merge ordered, so that it
/// does not stay among the merges under way.
#[tokio::test]
async fn a_claim_the_record_never_shows_is_given_up_unlent() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        local.hold_claims(true);
        here.lock().unwrap().merges = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    bench.local.change(two_small_frozen).unwrap();
    let (_, _, into) = the_merge();
    eventually("the merge is claimed", || claims_of(&bench, &into) == 1).await;
    tokio::time::timeout(crate::work::CLAIM_LEFT + crate::work::TICK * 3, async {
        while !lets_go(&bench, &into) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the claim never shown is let go");
    assert!(
        bench.here.lock().unwrap().merged.is_empty(),
        "no merge is ordered"
    );
    assert!(bench.local.state().merging.is_empty(), "nothing is lent");
    bench.end().await;
}

/// A claim the record takes only once its disk is open here no more (the
/// machine moved meanwhile): given up, nothing lent and no merge ordered.
#[tokio::test]
async fn a_claim_taken_once_its_disk_is_here_no_more_is_given_up_unlent() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        local.hold_claims(true);
        here.lock().unwrap().merges = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    bench.local.change(two_small_frozen).unwrap();
    let (_, _, into) = the_merge();
    eventually("the merge is claimed", || claims_of(&bench, &into) == 1).await;
    bench
        .local
        .change(|state| {
            let volume = state
                .volumes
                .get_mut(&VolumeName::from("m.root"))
                .expect("the machine's disk");
            volume.open = Some("worker-1".into());
            volume.held = None;
        })
        .unwrap();
    bench.local.hold_claims(false);
    eventually("the claim is let go", || lets_go(&bench, &into)).await;
    assert!(
        bench.here.lock().unwrap().merged.is_empty(),
        "no merge is ordered"
    );
    assert!(bench.local.state().merging.is_empty(), "nothing is lent");
    bench.end().await;
}

/// A worker started again whose view does not yet hold every report of its
/// own the record took (it does not follow its record yet) neither merges
/// nor gives anything up: over a view behind a Merged the record took, the
/// run would be chosen again under the same name and its refusal would
/// forget the layer the chains name. Once it follows, it does both.
#[tokio::test]
async fn a_worker_that_does_not_follow_its_record_yet_neither_merges_nor_gives_up() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        here.lock().unwrap().merges = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    bench.local.follows(false);
    // And a conversation that opens meanwhile with a merge held unfinished
    // of a disk not run here.
    let conversations = bench.shared.parts.link.heard.conversations();
    bench.here.lock().unwrap().unfinished = vec![unfinished(
        "gone.root",
        &[String::from("gone.root.x"), String::from("gone.root.y")],
        "gone.root.munfinished",
    )];
    restart_storage(&bench.here);
    eventually("a new conversation", || {
        bench.shared.parts.link.heard.conversations() > conversations
    })
    .await;
    let orphan = LayerName::from("gone.root.mforgotten");
    bench
        .local
        .change(|state| {
            two_small_frozen(state);
            state.claims.insert(
                orphan.clone(),
                crate::state::Claim {
                    run: vec![
                        LayerName::from("gone.root.a"),
                        LayerName::from("gone.root.b"),
                    ],
                    by: "worker-0".into(),
                },
            );
        })
        .unwrap();
    let (_, _, into) = the_merge();
    tokio::time::sleep(crate::work::CLAIM_LEFT + crate::work::TICK * 2).await;
    assert_eq!(claims_of(&bench, &into), 0, "nothing is claimed");
    assert!(
        bench.here.lock().unwrap().merged.is_empty(),
        "nothing is ordered"
    );
    assert!(!lets_go(&bench, &orphan.0), "nothing is given up");
    assert!(!forgets(&bench, &orphan.0), "nothing is forgotten");
    assert!(
        !forgets(&bench, "gone.root.munfinished"),
        "no unfinished merge is given up"
    );
    bench.local.follows(true);
    eventually("the unfinished merge is given up once it follows", || {
        forgets(&bench, "gone.root.munfinished")
    })
    .await;
    eventually("the merge is claimed once it follows", || {
        claims_of(&bench, &into) == 1
    })
    .await;
    tokio::time::timeout(crate::work::CLAIM_LEFT + crate::work::TICK * 3, async {
        while !lets_go(&bench, &orphan.0) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the claim nothing takes up is given up once it follows");
    bench.end().await;
}

/// A refusal of a claim (or of a Merged) whose merged layer the record took
/// as the refusal is judged (a worker asking again over a view behind the
/// record's Merged): judged taken from one read, its loan ends, and nothing
/// is forgotten or let go.
#[tokio::test]
async fn a_refusal_of_a_merge_the_record_took_forgets_nothing() {
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        here.lock().unwrap().merges = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    let (_, run, into) = the_merge();
    let run: Vec<LayerName> = run
        .iter()
        .map(|layer| LayerName::from(layer.as_str()))
        .collect();
    let taken = (LayerName::from(into.as_str()), run.clone());
    bench.local.before_fate(move |local| {
        local
            .change(|state| {
                state.replaced.insert(
                    taken.0.clone(),
                    crate::state::Replaced {
                        run: taken.1.clone(),
                        // Another worker's read: this one has no swap to do.
                        readers: BTreeSet::from(["worker-1".into()]),
                    },
                );
            })
            .unwrap();
    });
    bench
        .local
        .change(|state| {
            two_small_frozen(state);
            state.claims.insert(
                LayerName::from("m.root.melsewhere"),
                crate::state::Claim {
                    run,
                    by: "worker-1".into(),
                },
            );
        })
        .unwrap();
    eventually("the merge is claimed", || claims_of(&bench, &into) == 1).await;
    eventually("the refusal is judged", || {
        bench
            .local
            .state()
            .replaced
            .contains_key(&LayerName::from(into.as_str()))
    })
    .await;
    tokio::time::sleep(crate::work::TICK + Duration::from_secs(1)).await;
    assert!(
        !forgets(&bench, &into),
        "the layer the record took is not forgotten"
    );
    assert!(!lets_go(&bench, &into), "nor let go");
    bench.end().await;
}

/// A worker whose view is behind the record's Merged of a run (the record
/// took X and every reader let the run go; the view's chain still has the
/// run): it chooses the run again
/// under the same name X, and the record answers its claim as taken
/// already, changing nothing. The claim is ended within a pass, nothing
/// lent or ordered, and X neither forgotten nor let go: the storage server
/// still holds the layer the chains name.
#[tokio::test]
async fn a_claim_over_a_view_behind_a_merge_the_record_took_is_answered_taken_and_forgets_nothing()
{
    let bench = Bench::prepared(Silences::default(), |_, local, here| {
        local.at_rules(virtax_cluster::rules::SEVENTEENTH);
        here.lock().unwrap().merges = true;
    })
    .await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    let (_, run, into) = the_merge();
    let run: Vec<LayerName> = run
        .iter()
        .map(|layer| LayerName::from(layer.as_str()))
        .collect();
    let taken = LayerName::from(into.as_str());
    let live = bench.local.record().volumes[&VolumeName::from("m.root")]
        .live
        .clone();
    // The view keeps the run; the record has it merged into X, whole, and
    // its row gone as every reader let the run go: nothing in the view says
    // X is taken, only the record's answer does.
    bench
        .local
        .view_behind(VolumeName::from("m.root"), run.clone(), live);
    bench
        .local
        .change(|state| {
            two_small_frozen(state);
            state.layers.insert(
                taken.clone(),
                crate::state::Layer {
                    is: crate::state::LayerIs::Frozen { whole: true },
                    segments: vec![crate::state::Placed {
                        on: "pool".into(),
                        at: 200,
                        by: "worker-0".into(),
                    }],
                },
            );
            state
                .volumes
                .get_mut(&VolumeName::from("m.root"))
                .expect("the machine's disk")
                .frozen = vec![taken.clone()];
            // Every reader let the run go: no row is kept, and no chain of
            // the record names a layer of the run any more (its chain names
            // X alone).
        })
        .unwrap();
    eventually("the run is claimed again, under X", || {
        claims_of(&bench, &into) >= 1
    })
    .await;
    tokio::time::timeout(crate::work::TICK * 2, async {
        while !lock(&bench.shared.disk_merges).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the claim answered taken is ended within two passes, before CLAIM_LEFT");
    assert!(!forgets(&bench, &into), "X is not forgotten");
    assert!(!lets_go(&bench, &into), "nor let go");
    assert!(
        bench.here.lock().unwrap().merged.is_empty(),
        "no merge is ordered"
    );
    assert!(bench.local.state().merging.is_empty(), "nothing is lent");
    bench.end().await;
}

/// A merge under way whose claim the record ended (its worker found dead,
/// though only cut off), told merged late: the record refuses the Merged
/// for want of a claim. Given up, only the worker's own merged layer, which
/// no chain names, is forgotten, and its loan ends; no layer of the run is
/// forgotten.
#[tokio::test]
async fn a_merged_told_after_the_record_ended_its_claim_forgets_only_its_own_layer() {
    let (bench, volume, run, into) = a_merge_held().await;
    bench
        .local
        .change(|state| {
            state.claims.remove(&LayerName::from(into.as_str()));
        })
        .unwrap();
    told(
        &bench,
        wire::told::Told::Merged(wire::TellMerged {
            volume,
            run: run.clone(),
            into: into.clone(),
            places: Some(wire::Places { places: Vec::new() }),
        }),
    )
    .await;
    eventually("its own merged layer is forgotten", || {
        forgets(&bench, &into)
    })
    .await;
    eventually("its loan ends", || bench.local.state().merging.is_empty()).await;
    for layer in &run {
        assert!(
            !forgets(&bench, layer),
            "no layer of the run is forgotten: {layer}"
        );
    }
    assert!(
        bench.local.state().volumes[&VolumeName::from("m.root")]
            .frozen
            .iter()
            .all(|layer| layer.0 != into),
        "no chain names the merged layer"
    );
    bench.end().await;
}
