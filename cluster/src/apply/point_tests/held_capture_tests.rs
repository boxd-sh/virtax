//! From the tenth rules, a capture of a machine a worker holds names no
//! chain at the ask: the worker freezes only the disks written to, and its
//! word that it took the point names each disk's top frozen layer.

use super::*;

fn at(rules: u32) -> State {
    cluster_from(State::from(proto::State {
        rules,
        ..Default::default()
    }))
}

/// m1 running on w1 over d1, whose chain is d1-base frozen under d1-live.
fn running(rules: u32) -> State {
    let mut state = at(rules);
    disk(&mut state, "d1");
    done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
    transition(&mut state, "m1", Phase::Running);
    state
}

fn layers(state: &State, volume: &str) -> Vec<(String, bool)> {
    crate::apply::volume(state, volume)
        .map(|volume| {
            volume
                .chain
                .iter()
                .map(|layer| (layer.layer.clone(), layer.is() == Is::Frozen))
                .collect()
        })
        .unwrap_or_default()
}

fn frozen(layer: &str) -> (String, bool) {
    (String::from(layer), true)
}

fn live(layer: &str) -> (String, bool) {
    (String::from(layer), false)
}

fn freezes(state: &mut State, volume: &str, live: &str) {
    done::<proto::Noted>(report(
        state,
        Reported::Frozen(proto::reported::Frozen {
            frozen: String::from(volume),
            live: String::from(live),
        }),
    ));
}

fn taken_with(point: &str, top: &str) -> Reported {
    Reported::Taken(proto::TakenHere {
        point: String::from(point),
        of: Some(proto::Taken {
            memory: vec![proto::MemoryRegion {
                at: 0,
                size: 1 << 20,
                layers: vec![String::from("m1.a")],
            }],
            disks: vec![proto::TakenDisk {
                name: String::from("boot"),
                volume: String::from("d1"),
                top: String::from(top),
            }],
        }),
        machine: String::from("m1"),
    })
}

fn refused(outcome: Outcome) -> Refusal {
    match outcome {
        Outcome::Refused(refusal) => refusal,
        Outcome::Done(_) => panic!("applied"),
    }
}

/// d1 as a disk with no frozen layer: its live layer alone, as a fresh disk
/// is once the layer under it that holds nothing is taken out.
fn base_taken_out(state: &mut State) {
    state.update::<Volumes, _>(&String::from("d1"), |volume| {
        volume.chain.retain(|layer| layer.is() == Is::Live);
    });
}

#[test]
fn from_the_tenth_rules_a_held_capture_moves_no_chain_at_the_ask() {
    let mut state = running(10);
    capture(&mut state, "p1");
    assert_eq!(layers(&state, "d1"), [frozen("d1-base"), live("d1-live")]);
    assert_eq!(layers(&state, "p1-disk"), []);
    assert!(
        state
            .table::<Layers>()
            .get(&LayerKey::named(&disk_layer("p1-live")))
            .is_none(),
        "the live layer the ask names is not taken as a layer"
    );
}

#[test]
fn from_the_tenth_rules_a_written_disk_s_point_disk_names_its_frozen_layers_up_to_the_top() {
    let mut state = running(10);
    capture(&mut state, "p1");
    freezes(&mut state, "d1", "d1-2");
    done::<proto::Noted>(report(&mut state, taken_with("p1", "d1-live")));
    assert_eq!(
        layers(&state, "d1"),
        [frozen("d1-base"), frozen("d1-live"), live("d1-2")]
    );
    assert_eq!(
        layers(&state, "p1-disk"),
        [frozen("d1-base"), frozen("d1-live")]
    );
}

#[test]
fn from_the_tenth_rules_a_disk_left_as_it_is_names_the_top_it_has() {
    let mut state = running(10);
    capture(&mut state, "p1");
    done::<proto::Noted>(report(&mut state, taken_with("p1", "d1-base")));
    assert_eq!(layers(&state, "d1"), [frozen("d1-base"), live("d1-live")]);
    assert_eq!(layers(&state, "p1-disk"), [frozen("d1-base")]);
}

#[test]
fn from_the_tenth_rules_the_top_only_reaches_as_far_as_it_names() {
    let mut state = running(10);
    capture(&mut state, "p1");
    freezes(&mut state, "d1", "d1-2");
    freezes(&mut state, "d1", "d1-3");
    done::<proto::Noted>(report(&mut state, taken_with("p1", "d1-live")));
    assert_eq!(
        layers(&state, "p1-disk"),
        [frozen("d1-base"), frozen("d1-live")],
        "a layer frozen after the point's top is not the point's"
    );
}

#[test]
fn from_the_tenth_rules_a_top_the_chain_has_not_frozen_is_refused_and_changes_nothing() {
    for top in ["d1-other", "d1-live"] {
        let mut state = running(10);
        capture(&mut state, "p1");
        let before = state.encode();
        let refusal = refused(report(&mut state, taken_with("p1", top)));
        assert!(
            refusal == malformed("a top that is a frozen layer of the captured disk's chain"),
            "{top}: {refusal:?}"
        );
        assert_eq!(state.encode(), before, "{top}: nothing changes");
    }
}

#[test]
fn from_the_tenth_rules_a_top_left_out_is_refused_for_a_disk_that_has_frozen_layers() {
    let mut state = running(10);
    capture(&mut state, "p1");
    let before = state.encode();
    let refusal = refused(report(&mut state, taken_with("p1", "")));
    assert!(
        refusal == malformed("the top frozen layer of a captured disk that has frozen layers"),
        "{refusal:?}"
    );
    assert_eq!(state.encode(), before);
}

#[test]
fn from_the_tenth_rules_a_disk_with_no_frozen_layer_and_no_top_gives_a_point_disk_of_no_layer() {
    let mut state = running(10);
    base_taken_out(&mut state);
    capture(&mut state, "p1");
    taken_noted(&mut state, "");
    assert_eq!(layers(&state, "p1-disk"), []);
    grant(&mut state, 1, Name::State(String::from("p1")));
    grant(&mut state, 2, Name::Memory(String::from("m1.a")));
    whole(&mut state, Name::Memory(String::from("m1.a")));
    done::<proto::Noted>(report(&mut state, Reported::Kept(String::from("p1"))));
    assert!(
        state
            .table::<Points>()
            .get(&String::from("p1"))
            .is_some_and(|point| point.ready),
        "a point whose disk names no layer is ready once the rest is kept"
    );
    assert!(disk_of(&state, "p1-disk").ready);
    assert!(
        pin::layers_of(&state, pin::Thing::Disk("p1-disk")).is_empty(),
        "a pin of the disk has nothing to keep"
    );
    done::<model::Disk>(apply(
        &mut state,
        change(Change::Pin(proto::Pin {
            thing: Some(proto::pin::Thing::Disk(String::from("p1-disk"))),
            pinned: true,
            to: Vec::new(),
        })),
    ));
    let pinned = pin::answered(&state, pin::Thing::Disk("p1-disk")).expect("pinned");
    assert_eq!(pinned.waiting, None, "{pinned:?}");
    assert_eq!(pinned.on, [String::from("w1")], "{pinned:?}");
    done::<model::Disk>(apply(
        &mut state,
        change(Change::CopyDisk(proto::CopyDisk {
            id: String::from("c1"),
            disk: String::from("p1-disk"),
            live: String::from("c1-live"),
            ..Default::default()
        })),
    ));
    assert_eq!(
        layers(&state, "c1"),
        [live("c1-live")],
        "a disk made from the point's starts as a fresh disk"
    );
    disk(&mut state, "d2");
    done::<proto::Placed>(apply(&mut state, point_machine("m2", "p1", "d2")));
}

fn taken_noted(state: &mut State, top: &str) {
    done::<proto::Noted>(report(state, taken_with("p1", top)));
}

#[test]
fn from_the_tenth_rules_a_word_told_again_leaves_the_point_s_chain_as_it_was() {
    let mut state = running(10);
    capture(&mut state, "p1");
    freezes(&mut state, "d1", "d1-2");
    taken_noted(&mut state, "d1-live");
    freezes(&mut state, "d1", "d1-3");
    taken_noted(&mut state, "d1-2");
    assert_eq!(
        layers(&state, "p1-disk"),
        [frozen("d1-base"), frozen("d1-live")]
    );
}

/// m1 hibernated on w1, its hibernation kept and its disk let go: no
/// worker holds it, then captured as p1.
fn hibernated_and_captured(rules: u32) -> State {
    let mut state = running(rules);
    done::<proto::Wanted>(apply(
        &mut state,
        change(Change::HibernateMachine(proto::HibernateMachine {
            machine: String::from("m1"),
        })),
    ));
    taken(&mut state, "m1.hibernate.1", "m1", "m1.a");
    grant(&mut state, 0, Name::State(String::from("m1.hibernate.1")));
    grant(&mut state, 1, Name::Memory(String::from("m1.a")));
    whole(&mut state, Name::Memory(String::from("m1.a")));
    done::<proto::Noted>(report(
        &mut state,
        Reported::Kept(String::from("m1.hibernate.1")),
    ));
    transition(&mut state, "m1", Phase::Hibernated);
    lets_go(&mut state, "d1");
    capture(&mut state, "p1");
    state
}

#[test]
fn a_hibernation_kept_is_captured_at_the_ask_from_the_tenth_rules_as_below_them() {
    let (ninth, tenth) = (hibernated_and_captured(9), hibernated_and_captured(10));
    for volume in ["d1", "p1-disk"] {
        assert_eq!(
            layers(&tenth, volume),
            layers(&ninth, volume),
            "{volume}: no worker holds the machine, so the record names the chain at the ask"
        );
    }
    assert_eq!(layers(&tenth, "d1"), [frozen("d1-base"), live("p1-live")]);
    assert_eq!(layers(&tenth, "p1-disk"), [frozen("d1-base")]);
}

#[test]
fn below_the_tenth_rules_a_capture_freezes_at_the_ask_and_the_top_is_not_read() {
    let mut state = running(9);
    capture(&mut state, "p1");
    assert_eq!(
        layers(&state, "d1"),
        [frozen("d1-base"), frozen("d1-live"), live("p1-live")]
    );
    assert_eq!(
        layers(&state, "p1-disk"),
        [frozen("d1-base"), frozen("d1-live")]
    );
    taken_noted(&mut state, "d1-base");
    assert_eq!(
        layers(&state, "p1-disk"),
        [frozen("d1-base"), frozen("d1-live")]
    );
}

fn captures_of(state: &State, volume: &str) -> Vec<proto::HeldCapture> {
    crate::apply::volume(state, volume)
        .map(|volume| volume.captures.clone())
        .unwrap_or_default()
}

fn word(state: &mut State, point: &str, top: &str) -> Outcome {
    report(state, taken_with(point, top))
}

/// The chain of the worker's must: p1 is taken over d1-live, frozen by the
/// hold, and p2 is asked at once, when d1's top frozen layer is d1-live.
fn back_to_back() -> State {
    let mut state = running(10);
    capture(&mut state, "p1");
    assert_eq!(
        captures_of(&state, "d1"),
        [proto::HeldCapture {
            disk: String::from("p1-disk"),
            asked: String::from("d1-base"),
            left: Vec::new(),
        }],
        "the ask notes the disk's top frozen layer"
    );
    freezes(&mut state, "d1", "d1-2");
    taken_noted(&mut state, "d1-live");
    assert_eq!(
        captures_of(&state, "d1"),
        [],
        "the word ends what the ask noted"
    );
    capture(&mut state, "p2");
    state
}

#[test]
fn from_the_tenth_rules_a_top_below_the_disk_s_top_at_the_ask_is_refused_and_changes_nothing() {
    let mut state = back_to_back();
    let before = state.encode();
    let refusal = refused(word(&mut state, "p2", "d1-base"));
    assert_eq!(
        refusal,
        malformed("a top no lower than the top frozen layer the captured disk had at the ask")
    );
    assert_eq!(state.encode(), before);
    assert_eq!(layers(&state, "p2-disk"), []);
}

#[test]
fn from_the_tenth_rules_a_top_at_or_above_the_disk_s_top_at_the_ask_is_taken() {
    let mut state = back_to_back();
    done::<proto::Noted>(word(&mut state, "p2", "d1-live"));
    assert_eq!(
        layers(&state, "p2-disk"),
        [frozen("d1-base"), frozen("d1-live")],
        "a disk left as it is names the top it had at the ask"
    );
    let mut state = back_to_back();
    freezes(&mut state, "d1", "d1-3");
    done::<proto::Noted>(word(&mut state, "p2", "d1-2"));
    assert_eq!(
        layers(&state, "p2-disk"),
        [frozen("d1-base"), frozen("d1-live"), frozen("d1-2")]
    );
}

#[test]
fn from_the_tenth_rules_a_point_removed_before_the_word_leaves_nothing_noted() {
    let mut state = back_to_back();
    done::<model::Point>(apply(
        &mut state,
        change(Change::RemovePoint(proto::RemovePoint {
            point: String::from("p2"),
        })),
    ));
    assert_eq!(captures_of(&state, "d1"), []);
}

/// d1-live, frozen by the hold into d1-2, whole and said to hold nothing
/// before the worker's word comes.
fn left_before_the_word(state: &mut State) {
    freezes(state, "d1", "d1-2");
    grant(state, 4, Name::Disk(String::from("d1-live")));
    whole(state, Name::Disk(String::from("d1-live")));
    done::<proto::Noted>(report(
        state,
        Reported::HoldsNothing(String::from("d1-live")),
    ));
}

#[test]
fn from_the_tenth_rules_a_top_that_left_as_holding_nothing_is_read_as_the_layer_under_it() {
    let mut state = running(10);
    capture(&mut state, "p1");
    left_before_the_word(&mut state);
    assert_eq!(layers(&state, "d1"), [frozen("d1-base"), live("d1-2")]);
    done::<proto::Noted>(word(&mut state, "p1", "d1-live"));
    assert_eq!(layers(&state, "p1-disk"), [frozen("d1-base")]);
}

#[test]
fn from_the_tenth_rules_a_top_that_left_with_nothing_under_it_gives_a_point_disk_of_no_layer() {
    let mut state = running(10);
    capture(&mut state, "p1");
    grant(&mut state, 3, Name::Disk(String::from("d1-base")));
    whole(&mut state, Name::Disk(String::from("d1-base")));
    done::<proto::Noted>(report(
        &mut state,
        Reported::HoldsNothing(String::from("d1-base")),
    ));
    left_before_the_word(&mut state);
    assert_eq!(layers(&state, "d1"), [live("d1-2")]);
    done::<proto::Noted>(word(&mut state, "p1", "d1-live"));
    assert_eq!(layers(&state, "p1-disk"), []);
    let mut state = running(10);
    capture(&mut state, "p1");
    grant(&mut state, 3, Name::Disk(String::from("d1-base")));
    whole(&mut state, Name::Disk(String::from("d1-base")));
    done::<proto::Noted>(report(
        &mut state,
        Reported::HoldsNothing(String::from("d1-base")),
    ));
    done::<proto::Noted>(word(&mut state, "p1", "d1-base"));
    assert_eq!(
        layers(&state, "p1-disk"),
        [],
        "the ask's top that left is read through as well"
    );
}

#[test]
fn from_the_tenth_rules_a_point_failed_before_the_word_leaves_nothing_noted() {
    let mut state = back_to_back();
    assert_eq!(captures_of(&state, "d1").len(), 1);
    transition(&mut state, "m1", Phase::Stopped);
    assert!(
        state
            .table::<Points>()
            .get(&String::from("p2"))
            .is_some_and(|point| point.failed.is_some()),
        "the point fails: its machine stopped before its state was kept"
    );
    assert_eq!(captures_of(&state, "d1"), [], "and its capture's note goes");
    let before = layers(&state, "d1");
    grant(&mut state, 5, Name::Disk(String::from("d1-live")));
    whole(&mut state, Name::Disk(String::from("d1-live")));
    done::<proto::Noted>(report(
        &mut state,
        Reported::HoldsNothing(String::from("d1-live")),
    ));
    assert_ne!(layers(&state, "d1"), before);
    assert_eq!(
        captures_of(&state, "d1"),
        [],
        "a layer taken out later notes nothing on it"
    );
}

#[cfg(test)]
mod unnamed_tests;
