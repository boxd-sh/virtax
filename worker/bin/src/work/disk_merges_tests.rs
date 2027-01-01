use super::*;
use crate::state::{Layer, LayerIs, Placed, Volume};

const MIB: u64 = 1 << 20;

/// A record whose disk `d` has `layers` frozen, bottom to top, each of the
/// given places (its map one of them), whole in the pool.
fn disk(layers: &[(&str, u64)]) -> State {
    let mut state = State::new(128 * MIB, Vec::new());
    let mut at = 0;
    for (name, places) in layers {
        let segments = (0..*places)
            .map(|_| {
                at += 1;
                Placed {
                    on: "pool".into(),
                    at,
                    by: "worker-0".into(),
                }
            })
            .collect();
        state.layers.insert(
            LayerName::from(*name),
            Layer {
                is: LayerIs::Frozen { whole: true },
                segments,
            },
        );
    }
    state.volumes.insert(
        VolumeName::from("d"),
        volume(layers.iter().map(|(name, _)| *name)),
    );
    state
}

fn volume<'a>(frozen: impl IntoIterator<Item = &'a str>) -> Volume {
    Volume {
        size: 1 << 30,
        frozen: frozen.into_iter().map(LayerName::from).collect(),
        live: Some(LayerName::from("live")),
        open: Some("worker-0".into()),
        held: None,
        lost: None,
        left: None,
    }
}

/// Room enough, beyond what is kept.
const PLENTY: Room = Room {
    free: 1000,
    kept: 10,
};

fn choose(state: &State, room: Room) -> Choice {
    chosen(
        state,
        &OnceCell::new(),
        &VolumeName::from("d"),
        &BTreeSet::new(),
        room,
    )
}

fn merged(choice: Choice) -> (Vec<String>, Rule) {
    match choice {
        Choice::Merge(merge) => (
            merge.run.iter().map(|layer| layer.0.clone()).collect(),
            merge.rule,
        ),
        other => panic!("no merge: {other:?}"),
    }
}

fn names(layers: &[&str]) -> Vec<String> {
    layers.iter().map(|layer| (*layer).to_owned()).collect()
}

#[test]
fn two_small_layers_lying_together_are_merged_and_one_alone_is_not() {
    assert_eq!(choose(&disk(&[("a", 2)]), PLENTY), Choice::Nothing);
    assert_eq!(
        merged(choose(&disk(&[("a", 2), ("b", 2)]), PLENTY)),
        (names(&["a", "b"]), Rule::Small)
    );
}

#[test]
fn a_whole_stretch_of_small_layers_is_one_merge() {
    let layers: Vec<(String, u64)> = (0..93).map(|at| (format!("h{at:03}"), 2)).collect();
    let borrowed: Vec<(&str, u64)> = layers
        .iter()
        .map(|(name, places)| (name.as_str(), *places))
        .collect();
    let (run, rule) = merged(choose(&disk(&borrowed), PLENTY));
    assert_eq!((run.len(), rule), (93, Rule::Small));
}

#[test]
fn three_layers_of_a_larger_class_wait_and_four_are_merged() {
    // 5 places: 4 of data, the class of 4 to 7.
    assert_eq!(
        choose(&disk(&[("a", 5), ("b", 6), ("c", 8)]), PLENTY),
        Choice::Nothing
    );
    assert_eq!(
        merged(choose(
            &disk(&[("a", 5), ("b", 6), ("c", 8), ("d", 5)]),
            PLENTY
        )),
        (names(&["a", "b", "c", "d"]), Rule::Tier)
    );
}

#[test]
fn a_small_layer_is_not_merged_into_a_large_one_until_the_fifth_layer_beyond() {
    // Alternating classes: no two small together, no four of a class.
    let four_beyond = [("a", 33), ("b", 2), ("c", 9), ("d", 2), ("e", 17)];
    assert_eq!(choose(&disk(&four_beyond), PLENTY), Choice::Nothing);
    let five_beyond = [("a", 33), ("b", 2), ("c", 9), ("d", 2), ("e", 17), ("f", 5)];
    assert_eq!(
        merged(choose(&disk(&five_beyond), PLENTY)),
        (names(&["b", "c"]), Rule::Bound),
        "the two lying together of fewest places"
    );
}

#[test]
fn a_layer_another_volume_ends_on_stops_a_run() {
    let mut state = disk(&[("a", 2), ("b", 2), ("c", 2)]);
    // A point's disk holds the chain up to b: a and b are named apart from c.
    state
        .volumes
        .insert(VolumeName::from("point-disk"), volume(["a", "b"]));
    assert_eq!(
        merged(choose(&state, PLENTY)),
        (names(&["a", "b"]), Rule::Small)
    );
    // And one that ends on a: nothing lies together any more.
    state
        .volumes
        .insert(VolumeName::from("older-point-disk"), volume(["a"]));
    assert_eq!(choose(&state, PLENTY), Choice::Nothing);
}

#[test]
fn a_pinned_layer_and_one_not_whole_are_never_in_a_run() {
    let state = disk(&[("a", 2), ("b", 2), ("c", 2)]);
    let pinned = BTreeSet::from([LayerName::from("b")]);
    assert_eq!(
        chosen(
            &state,
            &OnceCell::new(),
            &VolumeName::from("d"),
            &pinned,
            PLENTY
        ),
        Choice::Nothing
    );
    let mut state = disk(&[("a", 2), ("b", 2), ("c", 2)]);
    state.layers.get_mut(&LayerName::from("a")).unwrap().is = LayerIs::Frozen { whole: false };
    assert_eq!(
        merged(choose(&state, PLENTY)),
        (names(&["b", "c"]), Rule::Small)
    );
}

#[test]
fn a_pool_at_what_it_keeps_still_merges_out_of_it_and_one_with_no_place_waits() {
    let state = disk(&[("a", 2), ("b", 2)]);
    // Three places free, all of them kept for what is new: the merge needs
    // three at most (each layer's one of data, and a map) and gives back
    // four, so it is lent them.
    assert_eq!(
        merged(choose(&state, Room { free: 3, kept: 3 })),
        (names(&["a", "b"]), Rule::Small)
    );
    assert_eq!(
        choose(&state, Room { free: 2, kept: 64 }),
        Choice::WaitsForRoom { need: 3 }
    );
}

#[test]
fn the_record_is_not_walked_for_a_disk_of_one_frozen_layer() {
    let state = disk(&[("a", 2)]);
    let namers = OnceCell::new();
    chosen(
        &state,
        &namers,
        &VolumeName::from("d"),
        &BTreeSet::new(),
        PLENTY,
    );
    assert!(namers.get().is_none());
}

/// A run a disk shares with a copy open on another worker is merged once in
/// the cluster: by the worker of the least-named namer open or held there,
/// which every worker finds alike from the record; the other leaves it, and
/// takes it up once that namer is neither open nor held.
#[test]
fn a_run_shared_with_a_copy_elsewhere_is_merged_by_one_namer_alone() {
    let mut state = disk(&[("a", 2), ("b", 2)]);
    let mut copy = volume(["a", "b"]);
    copy.open = Some("worker-1".into());
    state.volumes.insert(VolumeName::from("c"), copy);
    let of = |state: &State, volume: &str| {
        chosen(
            state,
            &OnceCell::new(),
            &VolumeName::from(volume),
            &BTreeSet::new(),
            PLENTY,
        )
    };
    assert_eq!(
        of(&state, "d"),
        Choice::Nothing,
        "the copy's worker merges it"
    );
    assert_eq!(merged(of(&state, "c")), (names(&["a", "b"]), Rule::Small));
    let c = VolumeName::from("c");
    state.volumes.get_mut(&c).unwrap().open = None;
    state.volumes.get_mut(&c).unwrap().held = Some("worker-1".into());
    assert_eq!(
        of(&state, "d"),
        Choice::Nothing,
        "held, as while its let-go waits for its merge, it is still the copy's"
    );
    state.volumes.get_mut(&c).unwrap().held = None;
    assert_eq!(
        merged(of(&state, "d")),
        (names(&["a", "b"]), Rule::Small),
        "once the copy is neither open nor held, the disk's worker merges it"
    );
}

/// A disk marked lost, or one held by a worker that is no longer a member,
/// is never its run's decider: it is never merged where it is, and a run it
/// would decide would be merged by no one.
#[test]
fn a_disk_lost_or_held_by_no_member_is_never_its_runs_decider() {
    let mut state = disk(&[("a", 2), ("b", 2)]);
    let mut copy = volume(["a", "b"]);
    copy.open = None;
    copy.held = Some("worker-1".into());
    state.volumes.insert(VolumeName::from("c"), copy);
    state.members = Some(BTreeSet::from(["worker-0".into(), "worker-1".into()]));
    let d = |state: &State| {
        chosen(
            state,
            &OnceCell::new(),
            &VolumeName::from("d"),
            &BTreeSet::new(),
            PLENTY,
        )
    };
    assert_eq!(d(&state), Choice::Nothing, "c, held by a member, decides");
    let c = VolumeName::from("c");
    state.volumes.get_mut(&c).unwrap().lost = Some("worker-1".into());
    assert_eq!(
        merged(d(&state)),
        (names(&["a", "b"]), Rule::Small),
        "c marked lost decides nothing: d merges"
    );
    state.volumes.get_mut(&c).unwrap().lost = None;
    state.members = Some(BTreeSet::from(["worker-0".into()]));
    assert_eq!(
        merged(d(&state)),
        (names(&["a", "b"]), Rule::Small),
        "c held by a worker no longer a member decides nothing: d merges"
    );
}
