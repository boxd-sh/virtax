use prost::Message;

use super::{Firsts, GRID, Places};
use crate::proto;
use crate::proto::segment::Use;
use crate::state::{Layers, Placed, PoolPlaces, PoolSize, PoolSizes, Rows, State, Wrote};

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

/// What prost writes for the agreed state with every field: written through
/// the protocol's own descriptors, the places set as its segments and
/// `size` as the one entry of its pool sizes and `layer` as its one stored
/// layer.
fn prost_whole(
    rest: &proto::State,
    places: &[proto::Segment],
    size: &PoolSize,
    layer: &proto::StoredLayer,
) -> Vec<u8> {
    use prost_reflect::{DescriptorPool, DynamicMessage, Value};
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let files = protox::compile(
        ["virtax/cluster/cluster.proto"],
        [here.join("proto"), here.join("../machine/proto")],
    )
    .expect("the protocol compiles");
    let pool = DescriptorPool::from_file_descriptor_set(files).expect("its descriptors");
    let state = pool
        .get_message_by_name("virtax.cluster.State")
        .expect("the state");
    let segment = pool
        .get_message_by_name("virtax.cluster.Segment")
        .expect("a place");
    let mut bytes = rest.encode_to_vec();
    let sizes = state
        .get_field_by_name("pool_sizes")
        .expect("the pool sizes field");
    prost::encoding::message::encode(sizes.number(), size, &mut bytes);
    let layers = state.get_field_by_name("layers").expect("the layers field");
    prost::encoding::message::encode(layers.number(), layer, &mut bytes);
    let mut whole = DynamicMessage::decode(state.clone(), bytes.as_slice()).expect("read");
    let field = state
        .get_field_by_name("segments")
        .expect("the segments field");
    whole.set_field(
        &field,
        Value::List(
            places
                .iter()
                .map(|row| {
                    Value::Message(
                        DynamicMessage::decode(segment.clone(), row.encode_to_vec().as_slice())
                            .expect("read"),
                    )
                })
                .collect(),
        ),
    );
    whole.encode_to_vec()
}

fn around() -> proto::State {
    proto::State {
        rules: 4,
        image_names: 3,
        ..Default::default()
    }
}

/// The stored layer the places' bytes test holds beside them.
fn stored() -> proto::StoredLayer {
    proto::StoredLayer {
        layer: Some(proto::StoredLayerName {
            name: Some(proto::stored_layer_name::Name::Disk(String::from(
                "d0-live",
            ))),
        }),
        whole: true,
        here: vec![String::from("w1")],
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
fn a_state_with_places_is_written_byte_for_byte_as_prost_writes_it_and_reads_back() {
    for count in [0, 1, 64, 65, 500] {
        let mut rows = some_places(count);
        if count > 3 {
            rows.push(rows[1].clone());
        }
        let size = PoolSize::new(String::from("storage-1"), 1 << 40);
        let mut state = State::from_ordered(around(), rows.clone());
        let Ok(_) = state.put::<PoolSizes>(size.clone());
        let Ok(_) = state.put::<Layers>(stored());
        let kept = state.encode();
        assert_eq!(
            kept,
            prost_whole(&around(), &rows, &size, &stored()),
            "{count} places"
        );
        assert_eq!(kept.len(), state.encoded_len());
        let again = State::decode(&kept).expect("read");
        assert!(again == state, "{count} places read back");
        assert!(again.segments().held().rows().eq(rows.iter()));
    }
}

#[test]
fn every_write_of_a_place_is_noted_with_its_position_and_a_state_taken_in_is_whole() {
    let kept = State::from_ordered(around(), some_places(10)).encode();
    let mut state = State::decode(&kept).expect("read");
    assert_eq!(state.take_touched().of::<PoolPlaces>(), Some(&Rows::Whole));
    let before = state.segments().get(4).cloned();
    state.use_place(4, held("w9", "d4"));
    let added = place("storage-3", GRID, held("w9", "d4"));
    let position = state.list_place(added.clone());
    assert_eq!(position, 10);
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
            10,
            Wrote {
                before: None,
                after: Some(Placed { at: 10, row: added }),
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
        let found = state.segments().position("storage-1", at);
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
        state.segments().position("storage-1", 2 * GRID)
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
    assert_eq!(state.segments().position("storage-1", 2 * GRID), Some(2));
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
    let writes: [(&str, Box<dyn Fn(&mut State)>); 3] = [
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
