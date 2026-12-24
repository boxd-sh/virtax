use super::*;

/// The layers of the first region of `machine` as the cluster has them.
fn layers_of(bench: &Bench, machine: &str) -> Vec<MemoryLayerName> {
    bench.local.state().machines[&MachineId::from(machine)].regions[0]
        .layers
        .clone()
}

/// Captures `machine` into `point`, waits until the point is ready, and
/// answers the layers of memory the point names. A capture is waited for as
/// long as a loaded host may take with it: these tests ask what the points
/// name, never how soon they are ready.
async fn captured(bench: &Bench, machine: &str, point: &str) -> Vec<MemoryLayerName> {
    want(
        &bench.local,
        Want::Capture {
            machine: machine.into(),
            point: point.into(),
        },
    )
    .await;
    want(
        &bench.local,
        Want::Wait {
            on: Awaited::Ready {
                point: point.into(),
            },
            seconds: 60,
        },
    )
    .await;
    bench.local.state().points[&PointId::from(point)]
        .memory()
        .cloned()
        .collect()
}

/// Takes `point` out of the cluster's record, as a person removing it does.
fn removed(bench: &Bench, point: &str) {
    bench
        .local
        .change(|state| state.points.remove(&PointId::from(point)))
        .expect("the point is taken out");
}

/// How many merges the host module has made.
fn merges(bench: &Bench) -> u64 {
    bench.memory.0.lock().unwrap().merged
}

/// Waits until the host module has made more than `before` merges, and the
/// cluster has the region of `machine` over the merged layer.
async fn merged_since(bench: &Bench, machine: &str, before: u64) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while merges(bench) <= before
            || layers_of(bench, machine).len() + 1 > super::super::MOST_LAYERS / 2
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the layers are merged and the cluster has the region made short");
}

/// Captures `machine` again and again, each time taking out the point
/// before, so that the newest point always names every layer under the
/// region, until the region has more than half the most a region may have;
/// answers the newest point's name.
async fn deep_with_newest_kept(bench: &Bench, machine: &str, prefix: &str) -> String {
    let mut before: Option<String> = None;
    let mut round = 0;
    loop {
        round += 1;
        let point = format!("{prefix}-{round}");
        captured(bench, machine, &point).await;
        if let Some(before) = before.replace(point.clone()) {
            removed(bench, &before);
        }
        if layers_of(bench, machine).len() > super::super::MOST_LAYERS / 2 || merges(bench) > 0 {
            return point;
        }
        assert!(round < super::super::MOST_LAYERS, "the region grows");
    }
}

/// A machine whose newest point is always kept, so that the point names every
/// layer under the region, has those layers merged once the region is past
/// half the most a region may have. The point goes on naming the layers it
/// had, and a machine carried on from it here, after the merge forgot them
/// here, is made over those very layers, brought from the pool.
#[tokio::test]
async fn a_point_s_layers_are_merged_past_half_and_a_carry_on_from_it_gets_its_own_layers() {
    let bench = Bench::new().await;
    bench.create("m-merged", "10.64.0.3").await;
    want(&bench.local, phase_of("m-merged", Phase::Running)).await;
    let before = merges(&bench);
    let point = deep_with_newest_kept(&bench, "m-merged", "p-merged").await;
    let named: Vec<MemoryLayerName> = bench.local.state().points[&PointId::from(point.as_str())]
        .memory()
        .cloned()
        .collect();
    merged_since(&bench, "m-merged", before).await;
    let after: Vec<MemoryLayerName> = bench.local.state().points[&PointId::from(point.as_str())]
        .memory()
        .cloned()
        .collect();
    assert_eq!(after, named, "the point goes on naming the layers it had");
    let region = layers_of(&bench, "m-merged");
    assert!(
        named.iter().any(|layer| !region.contains(layer)),
        "the region went over to the merged layer: {region:?}"
    );
    for layer in &named {
        assert!(
            bench
                .local
                .state()
                .memory
                .get(layer)
                .is_some_and(|found| found.whole),
            "{layer} stays whole in the pool while the point names it"
        );
    }
    want(
        &bench.local,
        Want::CarryOn {
            point: point.as_str().into(),
            machine: "n-merged".into(),
        },
    )
    .await;
    want(&bench.local, phase_of("n-merged", Phase::Running)).await;
    let carried = layers_of(&bench, "n-merged");
    assert_eq!(
        carried[..carried.len() - 1],
        named[..],
        "the machine carried on from the point is made over the point's own layers"
    );
    bench.end().await;
}

/// A machine carried on here from a point of the first, which has the
/// point's layers under its region, keeps them: the first machine's merge
/// past half takes none of what the other machine has.
#[tokio::test]
async fn a_merge_past_half_takes_nothing_another_machine_here_has() {
    let bench = Bench::new().await;
    bench.create("m-fork", "10.64.0.3").await;
    want(&bench.local, phase_of("m-fork", Phase::Running)).await;
    captured(&bench, "m-fork", "p-fork").await;
    want(
        &bench.local,
        Want::CarryOn {
            point: "p-fork".into(),
            machine: "n-fork".into(),
        },
    )
    .await;
    want(&bench.local, phase_of("n-fork", Phase::Running)).await;
    let theirs = layers_of(&bench, "n-fork");
    let shared: Vec<MemoryLayerName> = theirs[..theirs.len() - 1].to_vec();
    assert!(!shared.is_empty(), "the machines share layers");
    let before = merges(&bench);
    deep_with_newest_kept(&bench, "m-fork", "q-fork").await;
    merged_since(&bench, "m-fork", before).await;
    let mine = layers_of(&bench, "m-fork");
    for layer in &shared {
        assert!(
            mine.contains(layer),
            "{layer}, which the other machine has, is not merged away: {mine:?}"
        );
    }
    assert_eq!(
        layers_of(&bench, "n-fork"),
        theirs,
        "the other machine's region is as it was"
    );
    bench.end().await;
}

/// The layers of memory something in the cluster's record names (a region or
/// a point), and those the host module here holds: what the pool must keep,
/// and what this worker keeps.
fn kept(bench: &Bench) -> (BTreeSet<MemoryLayerName>, BTreeSet<MemoryLayerName>) {
    let state = bench.local.state();
    let named: BTreeSet<MemoryLayerName> = state
        .points
        .values()
        .flat_map(|point| point.memory())
        .chain(
            state
                .machines
                .values()
                .flat_map(|machine| machine.regions.iter().flat_map(|region| &region.layers)),
        )
        .cloned()
        .collect();
    let module = bench.memory.0.lock().unwrap();
    (named, module.layers.clone())
}

/// Two hundred rounds of capturing a machine and taking out the point
/// before: the region never reaches the most a region may have, and the
/// layers of memory the record names, and those the host module here holds,
/// come back to a steady number.
///
/// How high either climbs between two merges is the host's: a merge is made
/// beside the captures, and on a loaded host more of them come before it
/// lands. What a leak would change is where they come back to: so each
/// stretch of [`MOST_LAYERS`] rounds of the later hundred, two merges' worth,
/// comes back as low as the earlier hundred did after its first merge, give
/// or take the layer of a forget still on its way; and once the rounds end
/// and the worker is left be, the host module holds nothing the record does
/// not name.
#[tokio::test]
async fn a_machine_captured_two_hundred_times_with_its_newest_point_kept_stays_short() {
    const MOST_LAYERS: usize = super::super::MOST_LAYERS;
    // Two hundred captures on a loaded host: a storage server slow to
    // answer one of them is waited for, not given up on and tried again.
    let bench = Bench::with_silences(super::super::Silences {
        any: Duration::from_secs(60),
        saving: Duration::from_secs(60),
    })
    .await;
    bench.create("m-loop", "10.64.0.3").await;
    want(&bench.local, phase_of("m-loop", Phase::Running)).await;
    let mut before: Option<String> = None;
    let mut deepest = 0;
    let mut known = Vec::new();
    for round in 1..=200 {
        let point = format!("p-loop-{round}");
        captured(&bench, "m-loop", &point).await;
        if let Some(before) = before.replace(point) {
            removed(&bench, &before);
        }
        deepest = deepest.max(layers_of(&bench, "m-loop").len());
        let (named, held) = kept(&bench);
        known.push((named.len(), held.len()));
    }
    assert!(
        deepest <= MOST_LAYERS / 2 + 2,
        "the region stays short of the most a region may have: {deepest}"
    );
    assert!(
        merges(&bench) >= 5,
        "the region was made short again and again"
    );
    let low = |rounds: &[(usize, usize)]| {
        rounds
            .iter()
            .fold((usize::MAX, usize::MAX), |(named, held), (n, h)| {
                (named.min(*n), held.min(*h))
            })
    };
    let steady = low(&known[MOST_LAYERS / 2..100]);
    for from in 100..=known.len() - MOST_LAYERS {
        let back = low(&known[from..from + MOST_LAYERS]);
        assert!(
            back.0 <= steady.0 + 1 && back.1 <= steady.1 + 1,
            "the layers named, and those held here, come back as low as before within {MOST_LAYERS} rounds: {steady:?} then {back:?} from round {}",
            from + 1
        );
    }
    let unnamed = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let (named, held) = kept(&bench);
            let unnamed: Vec<MemoryLayerName> = held.difference(&named).cloned().collect();
            if unnamed.is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let (named, held) = kept(&bench);
    assert!(
        unnamed.is_ok(),
        "the host module holds layers nothing names: {:?}",
        held.difference(&named).collect::<Vec<_>>()
    );
    bench.end().await;
}
