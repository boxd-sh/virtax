use std::collections::BTreeMap;

use super::{Firsts, GRID, Places};
use crate::proto;
use crate::proto::segment::Use;
use crate::state::{Placed, PoolPlaces, Rows, State, Wrote};

fn held(by: &str, layer: &str) -> Option<Use> {
    Some(Use::Held(proto::segment::Held {
        by: String::from(by),
        layer: Some(proto::StoredLayerName {
            name: Some(proto::stored_layer_name::Name::Disk(String::from(layer))),
        }),
        incarnation: 1,
        sequence: 2,
    }))
}

fn free() -> Option<Use> {
    Some(Use::Free(proto::segment::Free {}))
}

fn place(on: &str, at: u64, r#use: Option<Use>) -> proto::Segment {
    proto::Segment {
        on: String::from(on),
        at,
        r#use,
    }
}

struct Dice(u64);

impl Dice {
    fn roll(&mut self, below: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % below.max(1)
    }
}

/// Places drawn from few, on the grid and off it, and far beyond any pool.
fn drawn(dice: &mut Dice) -> (String, u64) {
    let on = format!("storage-{}", dice.roll(3));
    let at = match dice.roll(6) {
        0 => GRID * dice.roll(8) + 4096,
        1 => (1 << 50) + GRID * dice.roll(3),
        2 => u64::MAX - dice.roll(2),
        3 => GRID * (1_024 * dice.roll(4) + dice.roll(3)),
        _ => GRID * dice.roll(40),
    };
    (on, at)
}

/// The place at `position` given the use `r#use`, as the state's write of
/// it does.
fn set_use(places: &mut Places, position: u64, r#use: Option<Use>) {
    if let Some(mut row) = places.get(position).cloned() {
        row.r#use = r#use;
        places.set(position, row);
    }
}

fn first_by_scan(places: &Places, on: &str, at: u64) -> Option<u64> {
    places
        .positioned()
        .find(|(_, row)| row.on == on && row.at == at)
        .map(|(position, _)| position)
}

#[test]
fn where_a_place_is_first_listed_is_what_a_scan_finds_after_every_write() {
    for seed in 1..=16_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x2545_f491_4f6c_dd1d));
        let mut places = Places::default();
        let mut asked = Vec::new();
        for step in 0..400 {
            let (on, at) = drawn(&mut dice);
            asked.push((on.clone(), at));
            match dice.roll(3) {
                0 if places.listed() > 0 => {
                    let position = dice.roll(places.listed());
                    set_use(&mut places, position, held("w1", &format!("l{step}")));
                }
                _ => {
                    places.push(place(&on, at, free()));
                }
            }
            for (on, at) in &asked {
                assert_eq!(
                    places.first(on, *at).map(|(position, _)| position),
                    first_by_scan(&places, on, *at),
                    "seed {seed} step {step}: {on} at {at}"
                );
            }
        }
    }
}

#[test]
fn a_place_listed_twice_is_found_where_it_is_first_listed_and_a_write_does_not_move_it() {
    let mut places: Places = [
        place("storage-1", 3 * GRID, free()),
        place("storage-1", 3 * GRID, held("w1", "d0-live")),
        place("storage-2", 5 * GRID + 4096, held("w2", "d1-live")),
        place("storage-2", 5 * GRID + 4096, free()),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        places.first("storage-1", 3 * GRID).map(|(at, _)| at),
        Some(0)
    );
    assert_eq!(
        places.first("storage-2", 5 * GRID + 4096).map(|(at, _)| at),
        Some(2)
    );
    set_use(&mut places, 0, held("w3", "d9-live"));
    set_use(&mut places, 1, free());
    assert_eq!(
        places.first("storage-1", 3 * GRID).map(|(at, _)| at),
        Some(0)
    );
    places.push(place("storage-1", 3 * GRID, free()));
    assert_eq!(
        places.first("storage-1", 3 * GRID).map(|(at, _)| at),
        Some(0)
    );
    assert_eq!(
        places.first("storage-3", 3 * GRID),
        None,
        "a volume never seen"
    );
}

#[test]
fn a_position_no_slot_holds_is_kept_beside_the_grid() {
    let mut firsts = Firsts::default();
    let beyond = [
        ("storage-1", 7 * GRID, u64::from(u32::MAX) - 1),
        ("storage-1", 8 * GRID, u64::from(u32::MAX)),
        ("storage-1", 9 * GRID, u64::MAX),
        ("storage-2", 7 * GRID + 1, 5),
        ("storage-3", u64::MAX, 6),
    ];
    for (on, at, position) in beyond {
        firsts.note(on, at, position);
    }
    for (on, at, position) in beyond {
        assert_eq!(firsts.first(on, at), Some(position), "{on} at {at}");
    }
    firsts.note("storage-1", 9 * GRID, 1);
    assert_eq!(
        firsts.first("storage-1", 9 * GRID),
        Some(u64::MAX),
        "the first stays the first"
    );
    assert_eq!(firsts.first("storage-1", 10 * GRID), None);
}

fn around() -> proto::State {
    proto::State {
        rules: 5,
        image_names: 3,
        ..Default::default()
    }
}

fn some_places(count: u64) -> Vec<proto::Segment> {
    (0..count)
        .map(|n| {
            place(
                if n % 2 == 0 { "storage-1" } else { "storage-2" },
                (n / 2) * GRID + if n % 11 == 0 { 4096 } else { 0 },
                match n % 3 {
                    0 => free(),
                    1 => held("w1", &format!("d{}", n % 5)),
                    _ => Some(Use::Sealed(proto::segment::Sealed {
                        layer: Some(proto::StoredLayerName {
                            name: Some(proto::stored_layer_name::Name::Memory(format!("m{n}"))),
                        }),
                    })),
                },
            )
        })
        .collect()
}

#[test]
fn every_write_of_a_place_is_noted_with_its_position_and_a_state_taken_in_is_whole() {
    let kept = State::from_ordered(around(), some_places(10)).encode();
    let mut state = State::decode(&kept).expect("read");
    assert_eq!(state.take_touched().of::<PoolPlaces>(), Some(&Rows::Whole));
    let listed = state.segments().len();
    let before = state.segments().get(4).cloned();
    state.use_place(4, held("w9", "d4"));
    let added = place("storage-3", GRID, held("w9", "d4"));
    let position = state.list_place(added.clone());
    assert_eq!(position, listed);
    let touched = state.take_touched();
    let Some(Rows::Changed(changed)) = touched.of::<PoolPlaces>() else {
        panic!("the places were written: {touched:?}");
    };
    let expected = [
        (
            4,
            Wrote {
                before: before.map(|row| Placed { at: 4, row }),
                after: state
                    .segments()
                    .get(4)
                    .cloned()
                    .map(|row| Placed { at: 4, row }),
            },
        ),
        (
            listed,
            Wrote {
                before: None,
                after: Some(Placed {
                    at: listed,
                    row: added,
                }),
            },
        ),
    ];
    assert_eq!(changed.clone(), expected.into_iter().collect());
    let as_it_was = state.segments().get(2).and_then(|row| row.r#use.clone());
    state.use_place(2, held("w1", "d7"));
    state.use_place(2, as_it_was);
    assert_eq!(
        state.take_touched().of::<PoolPlaces>(),
        None,
        "a place written back as it was"
    );
    state.use_place(99, free());
    assert_eq!(
        state.take_touched().of::<PoolPlaces>(),
        None,
        "no place at that position"
    );
}

#[test]
fn a_copy_of_the_state_shares_its_places_until_one_writes() {
    let state = State::from_ordered(around(), some_places(300));
    let mut copy = state.clone();
    let shares = |one: &State, two: &State, at: u64| {
        one.holding::<PoolPlaces>()
            .shares(two.holding::<PoolPlaces>(), at)
    };
    assert!((0..300).all(|at| shares(&state, &copy, at)));
    copy.use_place(130, free());
    assert!(!shares(&state, &copy, 130));
    assert!(shares(&state, &copy, 0) && shares(&state, &copy, 299));
    assert_ne!(
        state.segments().get(130),
        copy.segments().get(130),
        "the original keeps its place"
    );
}

#[test]
fn a_write_of_the_places_that_answers_it_wrote_nothing_changes_nothing() {
    let mut state = State::from_ordered(around(), some_places(200));
    let _ = state.take_touched();
    let before = state.clone();
    let answer =
        state.write::<PoolPlaces>(3, Some(place("storage-9", 0, free())), |places, row| {
            places.push(row?);
            let mut written = places.get(3).cloned()?;
            written.r#use = held("w9", "d9");
            places.set(3, written);
            None
        });
    assert_eq!(answer, None);
    assert!(state == before, "the rows are as they were");
    assert!(*state.derived() == *before.derived(), "and what they feed");
    assert!(
        state.take_touched().is_empty(),
        "and nothing is noted touched"
    );
    assert_eq!(state.segments().len(), 200);
}

/// Whether a write of the places through the state is refused, and the
/// state then as it was with nothing touched.
fn refused(
    state: &State,
    key: u64,
    row: proto::Segment,
    write: impl FnOnce(&mut Places, Option<proto::Segment>) -> Option<(u64, Option<proto::Segment>)>,
) -> bool {
    let mut written = state.clone();
    let _ = written.take_touched();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        written.write::<PoolPlaces>(key, Some(row), write);
    }));
    match outcome {
        Err(_) => {
            assert!(
                written == *state,
                "a refused write leaves the rows as they were"
            );
            assert!(written.take_touched().is_empty(), "and touches nothing");
            true
        }
        Ok(()) => false,
    }
}

#[test]
fn a_write_under_a_key_other_than_the_place_it_writes_is_refused() {
    let state = State::from_ordered(around(), some_places(200));
    let new = || place("storage-9", 0, free());
    let used = |key: u64| {
        let mut written = state.segments().get(key).cloned().expect("listed");
        written.r#use = held("w9", "d9");
        written
    };
    let at_another = |key: u64| {
        move |places: &mut Places, row: Option<proto::Segment>| {
            let mut written = places.get(key).cloned()?;
            written.r#use = row?.r#use;
            let before = places.set(key, written)?;
            Some((key, Some(before)))
        }
    };
    assert!(
        refused(&state, 5, used(5), at_another(7)),
        "a set at 7 under key 5 answering the row it replaced: refused in every build"
    );
    assert!(
        refused(&state, 5, new(), |places, row| Some((
            places.push(row?),
            None
        ))),
        "a push under the key of a listed place answering none replaced: refused in every build"
    );
    assert!(
        refused(&state, 203, new(), |places, row| Some((
            places.push(row?),
            None
        ))),
        "a push under a key past the end answering none replaced: refused in every build (the copy holds no row there)"
    );
    assert_eq!(
        refused(&state, 5, used(5), |places, _| {
            for key in [9, 5] {
                let mut written = places.get(key).cloned()?;
                written.r#use = held("w9", "d9");
                places.set(key, written);
            }
            let before = state.segments().get(5).cloned();
            Some((5, before))
        }),
        cfg!(debug_assertions),
        "a write at 5 and at 9 under key 5: refused where debug assertions are on"
    );
    assert_eq!(
        refused(&state, 5, used(5), |places, row| {
            let before = places.set(5, row?)?;
            Some((77, Some(before)))
        }),
        cfg!(debug_assertions),
        "a set at 5 answering the place 77: refused where debug assertions are on"
    );
    assert!(
        !refused(&state, 5, used(5), |places, row| {
            let before = places.set(5, row?)?;
            Some((5, Some(before)))
        }),
        "the places' own shape of a set is taken"
    );
}

#[test]
fn one_write_of_a_place_allocates_no_more_than_a_path_through_each_index() {
    // A set changes the old and the new value's entry in each of the two
    // indexes, each through an outer and an inner tree: 8 paths.
    const PATHS: u64 = 8;
    use crate::state::tests::allocations::counted;
    let mut made = Vec::new();
    for listed in [1_000_u64, 20_000, 400_000] {
        let mut state = State::from_ordered(around(), some_places(listed));
        let _ = state.take_touched();
        let at = listed / 2 + 1;
        let set = counted(|| state.use_place(at, held("w9", "d1")));
        let pushed = counted(|| {
            state.list_place(place("storage-9", 0, free()));
        });
        made.push((set, pushed));
    }
    let doublings = [0_u64, 5, 5];
    assert!(
        made.windows(2)
            .zip(&doublings[1..])
            .all(|(pair, doublings)| {
                let most = PATHS * 2 * doublings;
                pair[1].0 <= pair[0].0 + most && pair[1].1 <= pair[0].1 + most
            }),
        "a write's allocations grow at most by a red-black path through each index a write changes, two nodes a doubling, never with the places listed (set, push at 1,000 / 20,000 / 400,000): {made:?}"
    );
}

#[test]
fn the_places_are_put_in_another_order_only_by_a_permutation_of_them() {
    let state = State::from_ordered(around(), some_places(5));
    let mut turned = state.clone();
    assert_eq!(turned.put_again("segments", &[4, 3, 2, 1, 0]), Some(true));
    let ats: Vec<u64> = turned.segments().iter().map(|place| place.at).collect();
    let mut back: Vec<u64> = state.segments().iter().map(|place| place.at).collect();
    back.reverse();
    assert_eq!(ats, back);
    for order in [
        &[0, 1, 2, 3][..],
        &[0, 1, 2, 3, 5],
        &[0, 1, 2, 3, 3],
        &[0, 1, 2, 3, 4, 4],
    ] {
        let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut state = state.clone();
            state.put_again("segments", order);
        }));
        assert!(
            refused.is_err(),
            "{order:?} is not a permutation of the five places"
        );
    }
}

/// The state with places on two volumes, the map of first places made to
/// name, for `storage-1` at `at`, the row at `position`.
fn misled(at: u64, position: u64) -> State {
    let mut state = State::from_ordered(
        around(),
        [
            place("storage-2", 0, free()),
            place("storage-2", GRID, free()),
            place("storage-1", 2 * GRID, held("w1", "d1")),
            place("storage-1", 3 * GRID + 4096, free()),
        ],
    );
    let mut places = state.holding::<PoolPlaces>().clone();
    places.beside_mut().mislead("storage-1", at, position);
    state.hold_anew::<PoolPlaces>(places);
    state
}

#[test]
fn a_map_of_first_places_that_names_another_row_never_gives_that_row() {
    let _on_purpose = super::out_of_step_on_purpose();
    for (at, position) in [(2 * GRID, 0), (3 * GRID + 4096, 1)] {
        let state = misled(at, position);
        let found = state
            .segments()
            .at("storage-1", at)
            .map(|(position, _)| position);
        assert_eq!(
            found,
            Some(if at == 2 * GRID { 2 } else { 3 }),
            "{at}: the row is found by reading every row"
        );
    }
    let mut held_again = misled(3 * GRID + 4096, 0);
    held_again.hold(
        "storage-1",
        3 * GRID + 4096,
        &held("w2", "d2").expect("held"),
    );
    assert_eq!(
        held_again
            .segments()
            .get(0)
            .and_then(|row| row.r#use.clone()),
        free(),
        "hold leaves the row the map named"
    );
    assert_eq!(
        held_again
            .segments()
            .get(3)
            .and_then(|row| row.r#use.clone()),
        held("w2", "d2")
    );
    let mut sealed = misled(3 * GRID + 4096, 1);
    let layer = proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::Disk(String::from("d3"))),
    };
    sealed.seal_at("storage-1", 3 * GRID + 4096, &layer);
    assert_eq!(
        sealed.segments().get(1).and_then(|row| row.r#use.clone()),
        free(),
        "seal_at leaves the row the map named"
    );
    assert!(matches!(
        sealed.segments().get(3).and_then(|row| row.r#use.clone()),
        Some(Use::Sealed(_))
    ));
    assert_eq!(sealed.segments().len(), 4, "and lists nothing again");
}

#[test]
fn a_grant_of_a_taken_place_is_refused_though_the_map_names_a_free_row() {
    let _on_purpose = super::out_of_step_on_purpose();
    let mut state = misled(2 * GRID, 0);
    let granted = crate::apply::apply_to(
        &mut state,
        proto::Change {
            change: Some(proto::change::Change::Reported(proto::Reported {
                reported: Some(proto::reported::Reported::Granted(
                    proto::reported::Granted {
                        runs: Vec::new(),
                        granted: Some(place("storage-1", 2 * GRID, None)),
                        to: Some(proto::StoredLayerName {
                            name: Some(proto::stored_layer_name::Name::Disk(String::from("d9"))),
                        }),
                        by: String::from("w2"),
                        also: Vec::new(),
                    },
                )),
                ..Default::default()
            })),
        },
    );
    assert!(
        matches!(&granted, crate::apply::Outcome::Refused(refusal) if refusal.detail_type.ends_with("SegmentTaken")),
        "{granted:?}"
    );
    assert_eq!(
        state.segments().get(2).and_then(|row| row.r#use.clone()),
        held("w1", "d1")
    );
}

#[test]
fn a_map_put_off_by_one_is_counted_and_a_hold_lands_on_the_right_volume_s_place() {
    let _on_purpose = super::out_of_step_on_purpose();
    let mut state = misled(2 * GRID, 1);
    let before = super::missed_here();
    let everywhere = super::first_places_missed();
    state.hold("storage-1", 2 * GRID, &held("w2", "d2").expect("held"));
    assert_eq!(
        super::missed_here() - before,
        1,
        "the one lookup the hold made is counted as a miss"
    );
    assert!(super::first_places_missed() > everywhere);
    assert_eq!(
        state.segments().get(2).cloned(),
        Some(place("storage-1", 2 * GRID, held("w2", "d2"))),
        "the hold lands on storage-1's place"
    );
    assert_eq!(
        state.segments().get(1).cloned(),
        Some(place("storage-2", GRID, free())),
        "the row the map named, on storage-2, is left as it was"
    );
    assert_eq!(state.segments().len(), 4, "and nothing is listed again");
}

#[test]
#[cfg(debug_assertions)]
fn a_map_out_of_step_stops_a_build_with_debug_assertions_unless_a_test_means_it() {
    let state = misled(2 * GRID, 1);
    let named = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        state.segments().at("storage-1", 2 * GRID).map(|(at, _)| at)
    }));
    assert!(
        named.is_err(),
        "a row the map names wrongly fails: {named:?}"
    );
    let mut lost: Places = [
        place("storage-1", 0, free()),
        place("storage-1", GRID, free()),
    ]
    .into_iter()
    .collect();
    lost.beside_mut().forget("storage-1", GRID);
    let forgot = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        lost.first("storage-1", GRID).map(|(at, _)| at)
    }));
    assert!(
        forgot.is_err(),
        "a listed place the map lacks fails: {forgot:?}"
    );
    let _on_purpose = super::out_of_step_on_purpose();
    assert_eq!(
        state.segments().at("storage-1", 2 * GRID).map(|(at, _)| at),
        Some(2)
    );
    assert_eq!(lost.first("storage-1", GRID).map(|(at, _)| at), None);
}

#[test]
fn a_write_of_a_place_that_would_move_it_is_refused() {
    let mut places: Places = [
        place("storage-1", 0, free()),
        place("storage-1", GRID, free()),
    ]
    .into_iter()
    .collect();
    for moved in [
        place("storage-1", 5 * GRID, free()),
        place("storage-2", GRID, free()),
    ] {
        let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut copy = places.clone();
            copy.set(1, moved.clone());
        }));
        assert!(refused.is_err(), "{moved:?}");
    }
    assert!(
        places
            .set(1, place("storage-1", GRID, held("w1", "d1")))
            .is_some(),
        "a use written"
    );
}

#[test]
fn a_chunk_filled_past_a_few_places_is_found_as_a_scan_finds_it_in_every_copy() {
    let mut places = Places::default();
    let mut copies = Vec::new();
    for n in 0..300u64 {
        let at = GRID * ((n * 37) % 1024);
        places.push(place("storage-1", at, free()));
        if n % 40 == 0 {
            copies.push(places.clone());
        }
        for asked in 0..=n {
            let at = GRID * ((asked * 37) % 1024);
            assert_eq!(
                places.first("storage-1", at).map(|(position, _)| position),
                first_by_scan(&places, "storage-1", at),
                "{n} places listed: the place at {at}"
            );
        }
    }
    for copy in copies {
        for at in (0..1024).map(|slot| slot * GRID) {
            assert_eq!(
                copy.first("storage-1", at).map(|(position, _)| position),
                first_by_scan(&copy, "storage-1", at),
                "a copy taken before the chunk changed form"
            );
        }
    }
}

type Scanned = (
    Vec<(super::LayerKey, Vec<u64>)>,
    Vec<((String, Option<super::LayerKey>), Vec<u64>)>,
);

/// The places' indexes as a scan of every place works them out.
fn scanned(places: &Places) -> Scanned {
    let mut by_layer = std::collections::BTreeMap::<super::LayerKey, Vec<u64>>::new();
    let mut by_holder =
        std::collections::BTreeMap::<(String, Option<super::LayerKey>), Vec<u64>>::new();
    for (position, place) in places.positioned() {
        match &place.r#use {
            Some(Use::Held(held)) => {
                let layer = held.layer.as_ref().map(super::LayerKey::of);
                if let Some(layer) = layer.clone() {
                    by_layer.entry(layer).or_default().push(position);
                }
                by_holder
                    .entry((held.by.clone(), layer))
                    .or_default()
                    .push(position);
            }
            Some(Use::Sealed(sealed)) => {
                if let Some(layer) = sealed.layer.as_ref() {
                    by_layer
                        .entry(super::LayerKey::of(layer))
                        .or_default()
                        .push(position);
                }
            }
            Some(Use::Free(_)) | None => {}
        }
    }
    (
        by_layer.into_iter().collect(),
        by_holder.into_iter().collect(),
    )
}

fn drawn_use(dice: &mut Dice) -> Option<Use> {
    let layer = |dice: &mut Dice| match dice.roll(5) {
        0 => None,
        1 => Some(proto::StoredLayerName { name: None }),
        2 => Some(proto::StoredLayerName {
            name: Some(proto::stored_layer_name::Name::Memory(format!(
                "m{}",
                dice.roll(3)
            ))),
        }),
        3 => Some(proto::StoredLayerName {
            name: Some(proto::stored_layer_name::Name::State(format!(
                "p{}",
                dice.roll(3)
            ))),
        }),
        _ => Some(proto::StoredLayerName {
            name: Some(proto::stored_layer_name::Name::Disk(format!(
                "d{}",
                dice.roll(4)
            ))),
        }),
    };
    match dice.roll(5) {
        0 => None,
        1 => free(),
        2 => Some(Use::Sealed(proto::segment::Sealed { layer: layer(dice) })),
        _ => Some(Use::Held(proto::segment::Held {
            by: format!("w{}", dice.roll(3)),
            layer: layer(dice),
            incarnation: dice.roll(3),
            sequence: dice.roll(9),
        })),
    }
}

#[test]
fn the_places_indexes_agree_with_a_scan_after_every_write_and_in_every_copy() {
    for seed in 1..=16_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let rows: Vec<proto::Segment> = (0..dice.roll(80))
            .map(|n| {
                let r#use = drawn_use(&mut dice);
                place("storage-1", n * GRID, r#use)
            })
            .collect();
        let mut places: Places = rows.into_iter().collect();
        let mut copies = Vec::new();
        for step in 0..300 {
            match dice.roll(4) {
                0 => {
                    let at = dice.roll(200) * GRID;
                    let r#use = drawn_use(&mut dice);
                    places.push(place("storage-2", at, r#use));
                }
                1 => copies.push((places.clone(), scanned(&places))),
                _ if places.listed() > 0 => {
                    let position = dice.roll(places.listed());
                    let r#use = drawn_use(&mut dice);
                    set_use(&mut places, position, r#use);
                }
                _ => {}
            }
            let (by_layer, by_holder) = scanned(&places);
            assert_eq!(
                places.entries::<super::ByLayer>(),
                by_layer,
                "seed {seed} step {step}"
            );
            assert_eq!(
                places.entries::<super::ByHolder>(),
                by_holder,
                "seed {seed} step {step}"
            );
        }
        for (copy, (by_layer, by_holder)) in copies {
            assert_eq!(copy.entries::<super::ByLayer>(), by_layer);
            assert_eq!(copy.entries::<super::ByHolder>(), by_holder);
        }
    }
}

/// What a reader of the derived figures sees: the pool volumes where
/// somebody has a place, with how many, and the places' uses and chunks.
fn read_as_a_reader(derived: &crate::state::Derived) -> impl PartialEq + std::fmt::Debug {
    let volumes: Vec<(String, u64)> = derived
        .pool_volumes()
        .filter(|on| derived.pool_taken_on(on) > 0)
        .map(|on| (on.to_owned(), derived.pool_taken_on(on)))
        .collect();
    (
        volumes,
        derived.pool_uses.clone(),
        derived.pool_chunks.clone(),
    )
}

/// The proof that what the places feed is built again
/// (`fed_is_built_again::<PoolPlaces>`): after every write, the state read
/// back from its bytes has the very figures the live state has, as a reader
/// sees them and raw, and they are what the places somebody has make: a
/// free place, which the runs do not hold, counts nowhere.
#[test]
fn what_a_reader_of_the_places_figures_sees_is_built_again_after_every_write() {
    reader_fed_is_built_again::<PoolPlaces>();
}

#[expect(
    clippy::extra_unused_type_parameters,
    reason = "the kind names, at the call, which kind's proof this is"
)]
fn reader_fed_is_built_again<K: crate::state::Registered>() {
    use crate::state::derived::PlaceTaken;
    struct Roll(u64);
    impl Roll {
        fn roll(&mut self, sides: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % sides
        }
    }
    let layer = |n: u64| proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::Disk(format!("d{n}"))),
    };
    let mut state = State::from(proto::State {
        rules: 5,
        ..Default::default()
    });
    let mut dice = Roll(0x2545_f491_4f6c_dd1d);
    let mut made_something = false;
    for step in 0..2_000 {
        let on = format!("storage-{}", dice.roll(2));
        let at = dice.roll(30) * GRID + if dice.roll(9) == 0 { 4096 } else { 0 };
        let by = format!("w{}", dice.roll(2));
        let named = layer(dice.roll(4));
        match dice.roll(5) {
            0 | 1 => state.hold(
                &on,
                at,
                &held(&by, &format!("d{}", dice.roll(4))).expect("held"),
            ),
            2 => state.give_back(&by, Some(&named), &[proto::SegmentAt { on, at }]),
            3 => state.seal_layer(&named),
            _ => state.free_layer(&named, dice.roll(2) == 0),
        }
        let taken_in = State::decode(&state.encode()).expect("read");
        assert_eq!(
            read_as_a_reader(taken_in.derived()),
            read_as_a_reader(state.derived()),
            "step {step}: a reader sees what the writes fed"
        );
        let mut somebody_has = crate::state::Derived::default();
        for place in state.segments().iter() {
            let taken = match place.r#use {
                Some(Use::Held(_)) => Some(PlaceTaken::Held),
                Some(Use::Sealed(_)) => Some(PlaceTaken::Sealed),
                Some(Use::Free(_)) | None => None,
            };
            if let Some(taken) = taken {
                somebody_has.pool_volumes.add(place.on.clone());
                somebody_has.pool_uses.add((place.on.clone(), taken));
                somebody_has
                    .pool_chunks
                    .add((place.on.clone(), place.at / super::CHUNK));
            }
        }
        made_something |= somebody_has != crate::state::Derived::default();
        assert_eq!(
            *state.derived(),
            somebody_has,
            "step {step}: fed as the places somebody has make"
        );
        assert_eq!(
            *taken_in.derived(),
            *state.derived(),
            "step {step}: read back, the same raw figures"
        );
    }
    assert!(made_something, "the writes made something");
}

fn listed_by_scan(places: &Places, on: &str, from: u64, to: u64) -> Vec<u64> {
    places
        .positioned()
        .filter(|(_, row)| row.on == on && (from..to).contains(&row.at))
        .map(|(position, _)| position)
        .collect()
}

fn listed(places: &Places, on: &str, from: u64, to: u64) -> Vec<u64> {
    let mut positions: Vec<u64> = places
        .listed_in(on, from, to)
        .map(|(position, _)| position)
        .collect();
    positions.sort_unstable();
    positions
}

#[test]
fn the_places_listed_in_a_stretch_are_every_listing_a_scan_finds_however_the_list_was_made() {
    for seed in 1..=24_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let rows: Vec<proto::Segment> = (0..dice.roll(600))
            .map(|_| {
                let (on, at) = match seed % 2 {
                    0 => drawn(&mut dice),
                    _ => (format!("storage-{}", dice.roll(2)), GRID * dice.roll(150)),
                };
                place(&on, at, free())
            })
            .collect();
        let mut pushed = Places::default();
        for row in &rows {
            pushed.push(row.clone());
        }
        let gathered: Places = rows.iter().cloned().collect();
        for _ in 0..200 {
            let (on, from) = drawn(&mut dice);
            let (_, end) = drawn(&mut dice);
            let (from, to) = (from.min(end), from.max(end).saturating_add(dice.roll(3)));
            let scanned = listed_by_scan(&pushed, &on, from, to);
            assert_eq!(
                listed(&pushed, &on, from, to),
                scanned,
                "seed {seed}: listed one by one, {on} from {from} to {to}"
            );
            assert_eq!(
                listed(&gathered, &on, from, to),
                scanned,
                "seed {seed}: taken in whole, {on} from {from} to {to}"
            );
        }
    }
}

#[test]
fn many_writes_into_one_chunk_in_one_change_copy_it_once() {
    use crate::state::tests::allocations::counted;
    const WRITES: u64 = 32;
    const ROWS_OF_A_CHUNK: u64 = 64;
    let places: Vec<proto::Segment> = (0..1_000_u64)
        .map(|n| place("storage-1", n * GRID, held("w1", &format!("d{n}"))))
        .collect();
    let sealed = || {
        Some(Use::Sealed(proto::segment::Sealed {
            layer: Some(proto::StoredLayerName {
                name: Some(proto::stored_layer_name::Name::Disk(String::from("d0"))),
            }),
        }))
    };
    let mut one_at_a_time = State::from_ordered(around(), places.clone());
    let mut at_once = State::from_ordered(around(), places);
    let _ = one_at_a_time.take_touched();
    let _ = at_once.take_touched();
    let single = counted(|| {
        for position in 0..WRITES {
            one_at_a_time.use_place(position, sealed());
        }
    });
    let batched = counted(|| at_once.use_places((0..WRITES).map(|position| (position, sealed()))));
    assert!(
        one_at_a_time
            .segments()
            .iter()
            .eq(at_once.segments().iter()),
        "the same places"
    );
    assert_eq!(
        one_at_a_time.derived(),
        at_once.derived(),
        "the same counts"
    );
    assert_eq!(
        one_at_a_time.take_touched().of::<PoolPlaces>(),
        at_once.take_touched().of::<PoolPlaces>(),
        "the same writes noted"
    );
    assert!(
        batched + (WRITES - 1) * ROWS_OF_A_CHUNK <= single,
        "{WRITES} writes into one chunk at once copy it once, one at a time {WRITES} times: at once {batched}, one at a time {single} allocations"
    );
}

#[test]
fn places_written_together_are_what_writing_them_one_at_a_time_makes() {
    for seed in 1..=32_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let listed = 1 + dice.roll(300);
        let mut together = State::from_ordered(around(), some_places(listed));
        let _ = together.take_touched();
        let mut one_by_one = together.clone();
        let uses: Vec<(u64, Option<Use>)> = (0..dice.roll(200))
            .map(|_| {
                let position = dice.roll(listed + 5);
                let r#use = match dice.roll(4) {
                    0 => free(),
                    1 => held("w2", &format!("d{}", dice.roll(3))),
                    2 => None,
                    _ => Some(Use::Sealed(proto::segment::Sealed {
                        layer: Some(proto::StoredLayerName {
                            name: Some(proto::stored_layer_name::Name::Disk(String::from("d1"))),
                        }),
                    })),
                };
                (position, r#use)
            })
            .collect();
        together.use_places(uses.clone());
        for (position, r#use) in uses {
            one_by_one.use_place(position, r#use);
        }
        assert_eq!(together.encode(), one_by_one.encode(), "seed {seed}");
        assert_eq!(together.derived(), one_by_one.derived(), "seed {seed}");
        assert_eq!(
            together.take_touched().of::<PoolPlaces>(),
            one_by_one.take_touched().of::<PoolPlaces>(),
            "seed {seed}"
        );
    }
}

#[test]
fn a_layer_s_places_written_in_one_change_copy_each_chunk_of_them_once() {
    use crate::state::tests::allocations::counted;
    let places: u64 = 640;
    let layer = proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::Disk(String::from("d1"))),
    };
    let mut state = State::from_ordered(
        around(),
        (0..places)
            .map(|n| place("storage-1", n * GRID, held("w1", "d1")))
            .collect::<Vec<_>>(),
    );
    let _ = state.take_touched();
    let handed: std::collections::HashSet<proto::StoredLayerName> =
        [layer.clone()].into_iter().collect();
    type Write<'a> = (&'a str, Box<dyn Fn(&mut State) + 'a>);
    let writes: [Write<'_>; 3] = [
        (
            "hand_over",
            Box::new(|state| state.hand_over("w1", "w2", &handed)),
        ),
        ("seal_layer", Box::new(|state| state.seal_layer(&layer))),
        (
            "free_layer",
            Box::new(|state| state.free_layer(&layer, true)),
        ),
    ];
    for (name, write) in writes {
        let mut written = state.clone();
        let made = counted(|| write(&mut written));
        println!("{name}: {made} allocations for {places} places");
        assert!(
            made <= 32 * places,
            "{name} of {places} places made {made} allocations: a chunk of 64 places is copied for each place it writes"
        );
    }
}

#[test]
fn a_map_that_names_a_later_listing_of_a_place_answers_the_first_and_counts_a_miss() {
    let _on_purpose = super::out_of_step_on_purpose();
    let mut places: Places = [
        place("storage-1", 0, free()),
        place("storage-1", GRID, held("w1", "d1")),
        place("storage-1", GRID, free()),
    ]
    .into_iter()
    .collect();
    places.beside_mut().mislead("storage-1", GRID, 2);
    let before = super::missed_here();
    assert_eq!(
        places.first("storage-1", GRID).map(|(at, _)| at),
        Some(1),
        "the place is answered where it is first listed, not at the later listing the map names"
    );
    assert_eq!(
        super::missed_here() - before,
        1,
        "the map naming the later listing is counted as a miss"
    );
}

#[test]
fn a_map_that_names_another_place_finds_a_place_listed_twice_where_it_is_first_listed() {
    let _on_purpose = super::out_of_step_on_purpose();
    let mut places: Places = [
        place("storage-1", 0, free()),
        place("storage-1", GRID, held("w1", "d1")),
        place("storage-1", 2 * GRID, free()),
        place("storage-1", GRID, free()),
    ]
    .into_iter()
    .collect();
    places.beside_mut().mislead("storage-1", GRID, 0);
    let before = super::missed_here();
    assert_eq!(
        places.first("storage-1", GRID).map(|(at, _)| at),
        Some(1),
        "the scan after a miss answers the first listing, not the last"
    );
    assert_eq!(super::missed_here() - before, 1);
}

#[test]
fn the_runs_kept_beside_the_places_are_the_runs_the_places_make_after_every_write() {
    use crate::state::runs::{Run, RunKey, Runs, Wrote};
    for seed in 1..=16_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x2545_f491_4f6c_dd1d));
        let mut state = State::from_ordered(around(), some_places(1 + dice.roll(200)));
        let mut kept: std::collections::BTreeMap<RunKey, Run> = state
            .runs()
            .rows()
            .map(|(key, run)| (key.clone(), run.clone()))
            .collect();
        let _ = state.take_ran();
        for step in 0..300 {
            let on = format!("storage-{}", 1 + dice.roll(2));
            let at = dice.roll(60) * GRID;
            let named = proto::StoredLayerName {
                name: Some(proto::stored_layer_name::Name::Disk(format!(
                    "d{}",
                    dice.roll(5)
                ))),
            };
            match dice.roll(5) {
                0 | 1 => state.hold(
                    &on,
                    at,
                    &held("w1", &format!("d{}", dice.roll(5))).expect("held"),
                ),
                2 => state.give_back("w1", Some(&named), &[proto::SegmentAt { on, at }]),
                3 => state.seal_layer(&named),
                _ => state.free_layer(&named, dice.roll(2) == 0),
            }
            assert_eq!(
                state.runs(),
                &Runs::of(state.segments().iter()),
                "seed {seed} step {step}: the runs kept"
            );
            for wrote in state.take_ran() {
                match wrote {
                    Wrote::Put(key, run) => {
                        kept.insert(key, run);
                    }
                    Wrote::Gone(key) => {
                        kept.remove(&key);
                    }
                }
            }
            let held: std::collections::BTreeMap<RunKey, Run> = state
                .runs()
                .rows()
                .map(|(key, run)| (key.clone(), run.clone()))
                .collect();
            assert_eq!(kept, held, "seed {seed} step {step}: the runs written");
        }
    }
}

#[test]
fn at_the_raise_the_places_are_listed_in_key_order_once_each_and_none_free() {
    let sealed = || {
        Some(Use::Sealed(proto::segment::Sealed {
            layer: Some(proto::StoredLayerName {
                name: Some(proto::stored_layer_name::Name::Disk(String::from("d1"))),
            }),
        }))
    };
    let mut state = State::from_ordered(
        around(),
        vec![
            place("storage-2", GRID, sealed()),
            place("storage-1", 3 * GRID, held("w1", "d0")),
            place("storage-1", 0, free()),
            place("storage-1", 3 * GRID, sealed()),
            place("storage-1", GRID, sealed()),
        ],
    );
    let runs = state.runs().clone();
    state.list_places_by_key();
    let listed: Vec<(String, u64, Option<Use>)> = state
        .segments()
        .iter()
        .map(|place| (place.on.clone(), place.at, place.r#use.clone()))
        .collect();
    assert_eq!(
        listed,
        vec![
            (String::from("storage-1"), GRID, sealed()),
            (String::from("storage-1"), 3 * GRID, held("w1", "d0")),
            (String::from("storage-2"), GRID, sealed()),
        ]
    );
    assert_eq!(state.runs(), &runs, "the runs are what they were");
}

/// What a walk of every place listed in `state` answers: for each pool
/// volume somebody has a place on (a free place is no place), its places
/// held and sealed, and every
/// listing that holds or seals a place, by volume and where it lies.
fn walked(state: &State) -> (BTreeMap<String, crate::apply::Counts>, Vec<(String, u64)>) {
    let mut counts: BTreeMap<String, crate::apply::Counts> = BTreeMap::new();
    let mut taken = Vec::new();
    for place in state.segments().iter() {
        match place.r#use {
            Some(Use::Held(_)) => counts.entry(place.on.clone()).or_default().held += 1,
            Some(Use::Sealed(_)) => counts.entry(place.on.clone()).or_default().sealed += 1,
            Some(Use::Free(_)) | None => continue,
        }
        taken.push((place.on.clone(), place.at));
    }
    taken.sort_unstable();
    (counts, taken)
}

/// Every read of what is counted of `state`'s places, held to a walk of
/// them: the counts of each volume, the volumes, the places used on each
/// and in a stretch of it drawn by `dice`, and the places taken there.
fn counted_as_walked(state: &State, dice: &mut Dice, said: &str) {
    let places = state.segments();
    let (counts, taken) = walked(state);
    let read: BTreeMap<String, crate::apply::Counts> = places
        .counts()
        .into_iter()
        .map(|(on, counted)| (String::from(on), counted))
        .collect();
    assert_eq!(read, counts, "{said}: the counts of each volume");
    let volumes: Vec<&str> = places.volumes().into_iter().collect();
    let walked_volumes: Vec<&str> = counts.keys().map(String::as_str).collect();
    assert_eq!(volumes, walked_volumes, "{said}: the volumes");
    for (on, counted) in &counts {
        assert_eq!(
            places.used_on(on),
            counted.held + counted.sealed,
            "{said}: the places used on {on}"
        );
    }
    for _ in 0..8 {
        let (on, from) = drawn(dice);
        let (_, end) = drawn(dice);
        let (from, to) = (
            from.min(end),
            from.max(end).saturating_add(dice.roll(3) * GRID),
        );
        let walked_in: Vec<u64> = taken
            .iter()
            .filter(|(volume, at)| *volume == on && (from..to).contains(at))
            .map(|(_, at)| *at)
            .collect();
        assert_eq!(
            places.used_in(&on, from, to),
            walked_in.len(),
            "{said}: the places used on {on} from {from} to {to}"
        );
        let mut read_in: Vec<u64> = places.taken_in(&on, from, to).collect();
        read_in.sort_unstable();
        assert_eq!(
            read_in, walked_in,
            "{said}: the places taken on {on} from {from} to {to}"
        );
    }
}

#[test]
fn what_is_counted_of_the_places_answers_what_a_walk_of_them_answers_after_every_write() {
    let layer = |n: u64| proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::Disk(format!("d{n}"))),
    };
    for seed in 1..=16_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let listed: Vec<proto::Segment> = (0..dice.roll(120))
            .map(|_| {
                let (on, at) = drawn(&mut dice);
                let r#use = drawn_use(&mut dice);
                place(&on, at, r#use)
            })
            .collect();
        let mut state = State::from_ordered(around(), listed);
        counted_as_walked(&state, &mut dice, &format!("seed {seed}, taken in"));
        for step in 0..200 {
            let (on, at) = drawn(&mut dice);
            let by = format!("w{}", dice.roll(3));
            let named = layer(dice.roll(4));
            match dice.roll(7) {
                0 | 1 => state.hold(
                    &on,
                    at,
                    &held(&by, &format!("d{}", dice.roll(4))).expect("held"),
                ),
                2 => state.give_back(&by, Some(&named), &[proto::SegmentAt { on, at }]),
                3 => state.seal_layer(&named),
                4 => state.free_layer(&named, dice.roll(2) == 0),
                5 => state.seal_at(&on, at, &named),
                _ if !state.segments().is_empty() => {
                    let position = dice.roll(state.segments().len());
                    let r#use = drawn_use(&mut dice);
                    state.use_place(position, r#use);
                }
                _ => {}
            }
            counted_as_walked(&state, &mut dice, &format!("seed {seed}, step {step}"));
        }
        let again = State::decode(&state.encode()).expect("read");
        counted_as_walked(&again, &mut dice, &format!("seed {seed}, read back"));
    }
}
