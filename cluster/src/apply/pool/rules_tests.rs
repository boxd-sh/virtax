//! The pool's rules a log replay checks, each held by a test of its own.

use std::collections::HashSet;

use crate::proto;
use crate::proto::segment::Use;
use crate::state::State;

fn disk(name: &str) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::Disk(String::from(name))),
    }
}

fn place(on: &str, at: u64, r#use: Option<Use>) -> proto::Segment {
    proto::Segment {
        on: String::from(on),
        at,
        r#use,
    }
}

fn free() -> Option<Use> {
    Some(Use::Free(proto::segment::Free {}))
}

fn held(by: &str, layer: &str) -> Option<Use> {
    Some(Use::Held(proto::segment::Held {
        by: String::from(by),
        layer: Some(disk(layer)),
        incarnation: 1,
        sequence: 1,
    }))
}

fn sealed(layer: &str) -> Option<Use> {
    Some(Use::Sealed(proto::segment::Sealed {
        layer: Some(disk(layer)),
    }))
}

fn uses(state: &State) -> Vec<Option<Use>> {
    state
        .segments()
        .iter()
        .map(|place| place.r#use.clone())
        .collect()
}

#[test]
fn a_place_listed_twice_is_found_where_it_is_first_listed() {
    let state = State::from_ordered(
        proto::State::default(),
        [
            place("storage-1", 0, free()),
            place("storage-1", 64 << 20, free()),
            place("storage-1", 0, held("w1", "d1")),
        ],
    );
    assert_eq!(
        state
            .segments()
            .at("storage-1", 0)
            .map(|(position, _)| position),
        Some(0)
    );
    let mut written = state.clone();
    written.hold("storage-1", 0, &held("w2", "d2").expect("held"));
    assert_eq!(
        uses(&written),
        [held("w2", "d2"), free(), held("w1", "d1")],
        "a hold writes the first listed and leaves the later one"
    );
}

#[test]
fn a_grant_of_a_listed_place_writes_it_where_it_stands_and_lists_nothing_again() {
    let granter = proto::Member {
        node: Some(proto::Learner {
            kind: Some(proto::learner::Kind::Worker(proto::Worker {
                name: String::from("w2"),
                ..Default::default()
            })),
        }),
        ..Default::default()
    };
    let rest = proto::State {
        ..Default::default()
    };
    let mut state = crate::state::members::with_members(rest, [granter]).with_places([
        place("storage-1", 0, free()),
        place("storage-1", 64 << 20, free()),
    ]);
    let _ = state.put::<crate::state::Volumes>(proto::Volume {
        name: String::from("v9"),
        chain: vec![proto::ChainLayer {
            layer: String::from("d9"),
            is: proto::chain_layer::Is::Live.into(),
        }],
        ..Default::default()
    });
    let granted = crate::apply::apply_to(
        &mut state,
        proto::Change {
            change: Some(proto::change::Change::Reported(proto::Reported {
                reported: Some(proto::reported::Reported::Granted(
                    proto::reported::Granted {
                        runs: Vec::new(),
                        granted: Some(place("storage-1", 64 << 20, None)),
                        to: Some(disk("d9")),
                        by: String::from("w2"),
                        also: vec![place("storage-1", 128 << 20, None)],
                    },
                )),
                ..Default::default()
            })),
        },
    );
    assert!(
        !matches!(granted, crate::apply::Outcome::Refused(_)),
        "{granted:?}"
    );
    let places: Vec<(String, u64)> = state
        .segments()
        .iter()
        .map(|place| (place.on.clone(), place.at))
        .collect();
    assert_eq!(
        places,
        [
            (String::from("storage-1"), 0),
            (String::from("storage-1"), 64 << 20),
            (String::from("storage-1"), 128 << 20),
        ],
        "the listed place stays where it is, only the unlisted one is listed last"
    );
    assert!(
        matches!(
            state.segments().get(1).and_then(|place| place.r#use.clone()),
            Some(Use::Held(held)) if held.by == "w2"
        ),
        "{:?}",
        uses(&state)
    );
}

#[test]
fn a_seal_at_a_place_seals_the_place_on_that_volume_at_that_offset_alone() {
    let mut state = State::from_ordered(
        proto::State::default(),
        [
            place("storage-2", 64 << 20, free()),
            place("storage-1", 128 << 20, free()),
            place("storage-1", 64 << 20, free()),
        ],
    );
    state.seal_at("storage-1", 64 << 20, &disk("d3"));
    assert_eq!(uses(&state), [free(), free(), sealed("d3")]);
}

#[test]
fn a_hand_over_hands_only_the_places_held_by_the_giver_for_those_layers() {
    let mut state = State::from_ordered(
        proto::State::default(),
        [
            place("storage-1", 0, held("w1", "d1")),
            place("storage-1", 64 << 20, sealed("d1")),
            place("storage-1", 128 << 20, held("w3", "d1")),
            place("storage-1", 192 << 20, held("w1", "d2")),
            place("storage-1", 256 << 20, free()),
            place("storage-1", 320 << 20, held("w1", "d1")),
        ],
    );
    state.hand_over("w1", "w2", &HashSet::from([disk("d1")]));
    assert_eq!(
        uses(&state),
        [
            held("w2", "d1"),
            sealed("d1"),
            held("w3", "d1"),
            held("w1", "d2"),
            free(),
            held("w2", "d1"),
        ]
    );
}

/// A state at `rules` where worker w2, a member, may be granted places of
/// disk layer d9, which volume v9 names, with every place of `free` free.
fn grantable(rules: u32, free_places: u64) -> State {
    let granter = proto::Member {
        node: Some(proto::Learner {
            kind: Some(proto::learner::Kind::Worker(proto::Worker {
                name: String::from("w2"),
                ..Default::default()
            })),
        }),
        ..Default::default()
    };
    let rest = proto::State {
        rules,
        ..Default::default()
    };
    let mut state = crate::state::members::with_members(rest, [granter]).with_places(
        (0..free_places)
            .map(|n| place("storage-1", n << 26, free()))
            .collect::<Vec<_>>(),
    );
    let _ = state.put::<crate::state::Volumes>(proto::Volume {
        name: String::from("v9"),
        chain: vec![proto::ChainLayer {
            layer: String::from("d9"),
            is: proto::chain_layer::Is::Live.into(),
        }],
        ..Default::default()
    });
    state
}

fn reported(reported: proto::reported::Reported) -> proto::Change {
    proto::Change {
        change: Some(proto::change::Change::Reported(proto::Reported {
            reported: Some(reported),
            ..Default::default()
        })),
    }
}

/// What every place is used as, by where it lies.
fn by_place(state: &State) -> std::collections::BTreeMap<(String, u64), Option<Use>> {
    let mut uses = std::collections::BTreeMap::new();
    for place in state.segments().iter() {
        uses.entry((place.on.clone(), place.at))
            .or_insert_with(|| place.r#use.clone());
    }
    uses
}

#[test]
fn from_the_fifth_rules_a_grant_and_a_give_back_by_runs_do_what_they_do_by_lists() {
    let listed = proto::reported::Granted {
        granted: Some(place("storage-1", 0, None)),
        to: Some(disk("d9")),
        by: String::from("w2"),
        also: (1..12).map(|n| place("storage-1", n << 26, None)).collect(),
        runs: Vec::new(),
    };
    let mut by_runs = proto::Reported {
        reported: Some(proto::reported::Reported::Granted(listed.clone())),
        ..Default::default()
    };
    crate::state::runs::by_runs(&mut by_runs);
    let Some(proto::reported::Reported::Granted(as_runs)) = by_runs.reported else {
        panic!("a grant stays a grant");
    };
    assert!(
        as_runs.also.is_empty() && as_runs.runs.len() == 1,
        "{as_runs:?}"
    );
    let mut lists = grantable(5, 8);
    let mut runs = grantable(5, 8);
    let _ = crate::apply::apply_to(
        &mut lists,
        reported(proto::reported::Reported::Granted(listed)),
    );
    let _ = crate::apply::apply_to(
        &mut runs,
        reported(proto::reported::Reported::Granted(as_runs)),
    );
    assert_eq!(by_place(&lists), by_place(&runs), "granted the same places");
    let given = proto::reported::GivenBack {
        layer: Some(disk("d9")),
        segments: (3..9)
            .map(|n| proto::SegmentAt {
                on: String::from("storage-1"),
                at: n << 26,
            })
            .collect(),
        node: String::from("w2"),
        runs: Vec::new(),
    };
    let mut given_by_runs = proto::Reported {
        reported: Some(proto::reported::Reported::GivenBack(given.clone())),
        ..Default::default()
    };
    crate::state::runs::by_runs(&mut given_by_runs);
    let Some(proto::reported::Reported::GivenBack(given_as_runs)) = given_by_runs.reported else {
        panic!("a give-back stays a give-back");
    };
    let _ = crate::apply::apply_to(
        &mut lists,
        reported(proto::reported::Reported::GivenBack(given)),
    );
    let _ = crate::apply::apply_to(
        &mut runs,
        reported(proto::reported::Reported::GivenBack(given_as_runs)),
    );
    assert_eq!(
        by_place(&lists),
        by_place(&runs),
        "given back the same places"
    );
}
