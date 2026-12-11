use prost::Message;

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

/// What prost writes for the agreed state with every field: written through
/// the protocol's own descriptors, the places set as its segments.
fn prost_whole(rest: &proto::State, places: &[proto::Segment]) -> Vec<u8> {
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
    let mut whole =
        DynamicMessage::decode(state.clone(), rest.encode_to_vec().as_slice()).expect("read");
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
        layers: vec![proto::StoredLayer {
            layer: Some(proto::StoredLayerName {
                name: Some(proto::stored_layer_name::Name::Disk(String::from(
                    "d0-live",
                ))),
            }),
            whole: true,
            here: vec![String::from("w1")],
        }],
        pool_sizes: [(String::from("storage-1"), 1 << 40)].into_iter().collect(),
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
fn a_state_with_places_is_written_byte_for_byte_as_prost_writes_it_and_reads_back() {
    for count in [0, 1, 64, 65, 500] {
        let mut rows = some_places(count);
        if count > 3 {
            rows.push(rows[1].clone());
        }
        let state = State::from_ordered(around(), rows.clone());
        let kept = state.encode();
        assert_eq!(kept, prost_whole(&around(), &rows), "{count} places");
        assert_eq!(kept.len(), state.encoded_len());
        let again = State::decode(&kept).expect("read");
        assert!(again == state, "{count} places read back");
        assert!(again.segments().iter().eq(rows.iter()));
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
            places.set(3, place("storage-9", 1, free()));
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

#[test]
fn a_write_under_a_key_other_than_the_place_it_writes() {
    let state = State::from_ordered(around(), some_places(200));
    let replaced_elsewhere = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut state = state.clone();
        state.write::<PoolPlaces>(5, Some(place("storage-9", 0, free())), |places, row| {
            let before = places.set(7, row?)?;
            Some((7, Some(before)))
        });
    }));
    assert_eq!(
        replaced_elsewhere.is_err(),
        cfg!(debug_assertions),
        "a write that answers the row it replaced at another place is caught by the state's check of the replaced row, in a debug build"
    );
    let appended_over_a_row = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut state = state.clone();
        state.write::<PoolPlaces>(5, Some(place("storage-9", 0, free())), |places, row| {
            Some((places.push(row?), None))
        });
    }));
    assert_eq!(
        appended_over_a_row.is_err(),
        cfg!(debug_assertions),
        "an append under the key of a listed place answers no row where one stands: caught the same way"
    );
    let mut beyond = state.clone();
    let _ = beyond.take_touched();
    beyond.write::<PoolPlaces>(203, Some(place("storage-9", 0, free())), |places, row| {
        Some((places.push(row?), None))
    });
    let touched = beyond.take_touched();
    let Some(Rows::Changed(changed)) = touched.of::<PoolPlaces>() else {
        panic!("written: {touched:?}");
    };
    assert_eq!(
        changed.keys().copied().collect::<Vec<_>>(),
        [203],
        "an append under a key past the end, answering nothing replaced, is caught by nothing in the state: it is noted under the key it was given though it lies at 200; the places' own writes are held to the right key by every_write_of_a_place_is_noted_with_its_position_and_a_state_taken_in_is_whole"
    );
}

#[test]
fn one_write_of_a_place_allocates_the_same_however_many_places_are_listed() {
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
    assert!(
        made.windows(2)
            .all(|pair| pair[1].0 <= pair[0].0 + 2 && pair[1].1 <= pair[0].1 + 2),
        "a write's allocations do not grow with the places listed (set, push at 1,000 / 20,000 / 400,000): {made:?}"
    );
}
