use std::any::TypeId;
use std::fmt::Debug;

use prost::Message;

use super::super::keys::{
    Grown, KEPT, KEPT_KEYS, KEY_LEAVES, Kept, KeyBytes, KeyUnread, Shaped, from_key_bytes,
    from_record, key_bytes, record,
};
use super::super::{Accounts, LayerKey, State, Tables};
use super::account;
use super::holdings::Numbered;
use crate::proto;
use crate::state::kinds::Tables as Held;

#[derive(Clone)]
pub(super) struct Seeded(pub(super) u64);

impl Seeded {
    pub(super) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub(super) fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    pub(super) fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[usize::try_from(self.below(from.len() as u64)).expect("a small index")]
    }
}

trait Drawn: Sized {
    fn drawn(seeded: &mut Seeded) -> Self;
}

impl Drawn for u64 {
    fn drawn(seeded: &mut Seeded) -> Self {
        match seeded.below(4) {
            0 => seeded.pick(&[0, 1, 0xFF, 0x100, u64::MAX, u64::MAX - 1, 1 << 63]),
            1 => seeded.below(300),
            _ => seeded.next(),
        }
    }
}

impl Drawn for Vec<u8> {
    fn drawn(seeded: &mut Seeded) -> Self {
        let length = seeded.pick(&[0, 0, 1, 1, 2, 3, 5, 8, 17]);
        (0..length)
            .map(|_| match seeded.below(3) {
                0 => seeded.pick(&[0x00, 0x00, 0xFF, 0x01, 0xFE]),
                _ => u8::try_from(seeded.below(256)).expect("a byte"),
            })
            .collect()
    }
}

impl Drawn for String {
    fn drawn(seeded: &mut Seeded) -> Self {
        let length = seeded.pick(&[0, 0, 1, 1, 2, 3, 5, 8]);
        (0..length)
            .map(|_| {
                seeded.pick(&[
                    '\0', '\0', 'a', 'b', '\u{1}', '\u{7f}', 'é', '\u{ffff}', '😀',
                ])
            })
            .collect()
    }
}

impl Drawn for LayerKey {
    fn drawn(seeded: &mut Seeded) -> Self {
        match seeded.below(5) {
            0 => Self::Absent,
            1 => Self::Unnamed,
            2 => Self::Disk(String::drawn(seeded)),
            3 => Self::Memory(String::drawn(seeded)),
            _ => Self::State(String::drawn(seeded)),
        }
    }
}

impl Drawn for Shaped {
    fn drawn(seeded: &mut Seeded) -> Self {
        match seeded.below(2) {
            0 => Self::First(String::drawn(seeded)),
            _ => Self::Second(String::drawn(seeded)),
        }
    }
}

impl Drawn for Grown {
    fn drawn(seeded: &mut Seeded) -> Self {
        match seeded.below(3) {
            0 => Self::First(String::drawn(seeded)),
            1 => Self::Between(String::drawn(seeded)),
            _ => Self::Second(String::drawn(seeded)),
        }
    }
}

impl<A: Drawn, B: Drawn> Drawn for (A, B) {
    fn drawn(seeded: &mut Seeded) -> Self {
        (A::drawn(seeded), B::drawn(seeded))
    }
}

impl<A: Drawn, B: Drawn, C: Drawn> Drawn for (A, B, C) {
    fn drawn(seeded: &mut Seeded) -> Self {
        (A::drawn(seeded), B::drawn(seeded), C::drawn(seeded))
    }
}

const SEEDS: [u64; 4] = [1, 2, 3, 4];
const KEYS: usize = 400;

/// Over keys drawn from `seed`, many of them alike: the bytes of two keys
/// sort as the keys do, each key reads back from its bytes alone, and a key
/// read from bytes with more after it leaves exactly that.
fn holds_the_format<K: KeyBytes + Drawn + Debug + Clone>(seed: u64) {
    let mut seeded = Seeded(seed);
    let keys: Vec<K> = (0..KEYS).map(|_| K::drawn(&mut seeded)).collect();
    for key in &keys {
        let bytes = key_bytes(key);
        assert_eq!(from_key_bytes::<K>(&bytes).as_ref(), Ok(key), "{key:?}");
        let mut followed = bytes.clone();
        followed.extend_from_slice(&[0x00, 0x01, 0xFF]);
        let mut left = followed.as_slice();
        assert_eq!(K::read_key(&mut left).as_ref(), Ok(key), "{key:?}");
        assert_eq!(left, &[0x00, 0x01, 0xFF], "{key:?}");
        assert_eq!(
            from_key_bytes::<K>(&followed),
            Err(KeyUnread::Trailing { left: 3 }),
            "{key:?}"
        );
    }
    for one in &keys {
        for other in &keys {
            assert_eq!(
                key_bytes(one).cmp(&key_bytes(other)),
                one.cmp(other),
                "{one:?} and {other:?}"
            );
        }
    }
}

/// Over byte strings drawn from `seed`, most of them near keys: each is
/// refused in words, or is a key whose bytes are exactly the string. No byte
/// string a store could hold makes a reader panic.
fn refuses_what_it_did_not_write<K: KeyBytes + Debug>(seed: u64) {
    let mut seeded = Seeded(seed);
    for _ in 0..4 * KEYS {
        let length = seeded.below(24);
        let bytes: Vec<u8> = (0..length)
            .map(|_| match seeded.below(2) {
                0 => seeded.pick(&[0x00, 0x00, 0x00, 0xFF, 0x01, 0xFE, 0x61]),
                _ => u8::try_from(seeded.below(256)).expect("a byte"),
            })
            .collect();
        if let Ok(key) = from_key_bytes::<K>(&bytes) {
            assert_eq!(key_bytes(&key), bytes, "{key:?} read from other bytes");
        }
    }
}

type Holds = (fn() -> TypeId, fn(u64), fn(u64));

/// Every type a kind's key is, with the property test that holds it.
const COVERED: &[Holds] = &[
    (
        TypeId::of::<Shaped>,
        holds_the_format::<Shaped>,
        refuses_what_it_did_not_write::<Shaped>,
    ),
    (
        TypeId::of::<LayerKey>,
        holds_the_format::<LayerKey>,
        refuses_what_it_did_not_write::<LayerKey>,
    ),
    (
        TypeId::of::<u64>,
        holds_the_format::<u64>,
        refuses_what_it_did_not_write::<u64>,
    ),
    (
        TypeId::of::<String>,
        holds_the_format::<String>,
        refuses_what_it_did_not_write::<String>,
    ),
    (
        TypeId::of::<Vec<u8>>,
        holds_the_format::<Vec<u8>>,
        refuses_what_it_did_not_write::<Vec<u8>>,
    ),
    (
        TypeId::of::<(String, u64)>,
        holds_the_format::<(String, u64)>,
        refuses_what_it_did_not_write::<(String, u64)>,
    ),
    (
        TypeId::of::<(String, String)>,
        holds_the_format::<(String, String)>,
        refuses_what_it_did_not_write::<(String, String)>,
    ),
    (
        TypeId::of::<(u64, String)>,
        holds_the_format::<(u64, String)>,
        refuses_what_it_did_not_write::<(u64, String)>,
    ),
    (
        TypeId::of::<(Vec<u8>, u64, String)>,
        holds_the_format::<(Vec<u8>, u64, String)>,
        refuses_what_it_did_not_write::<(Vec<u8>, u64, String)>,
    ),
];

#[test]
fn every_kept_kinds_key_sorts_as_its_bytes_and_reads_back() {
    for (field, key, name) in KEPT_KEYS {
        let Some((_, holds, refuses)) = COVERED.iter().find(|(covered, _, _)| covered() == key())
        else {
            panic!(
                "the key of {field} ({}) has no property test: add its type to COVERED",
                name()
            );
        };
        for seed in SEEDS {
            holds(seed);
            refuses(seed);
        }
    }
}

#[test]
fn every_covered_key_type_sorts_as_its_bytes_and_reads_back() {
    for (_, holds, refuses) in COVERED {
        for seed in SEEDS {
            holds(seed);
            refuses(seed);
        }
    }
}

/// The bytes a kind kept row by row keeps a key under.
fn kept_under<K: Kept>(key: &K::Key) -> Vec<u8> {
    key_bytes(key)
}

#[test]
fn the_keys_bytes_are_the_format() {
    assert_eq!(
        kept_under::<Accounts>(&String::from("a\0")),
        [0x61, 0x00, 0xFF, 0x00, 0x00]
    );
    assert_eq!(kept_under::<Numbered>(&7), [0, 0, 0, 0, 0, 0, 0, 7]);
    assert_eq!(key_bytes(&0u64), [0; 8]);
    assert_eq!(key_bytes(&1u64), [0, 0, 0, 0, 0, 0, 0, 1]);
    assert_eq!(
        key_bytes(&0x0102_0304_0506_0708u64),
        [1, 2, 3, 4, 5, 6, 7, 8]
    );
    assert_eq!(key_bytes(&u64::MAX), [0xFF; 8]);
    assert_eq!(key_bytes(&String::new()), [0x00, 0x00]);
    assert_eq!(key_bytes(&String::from("ab")), [0x61, 0x62, 0x00, 0x00]);
    assert_eq!(
        key_bytes(&String::from("a\0b")),
        [0x61, 0x00, 0xFF, 0x62, 0x00, 0x00]
    );
    assert_eq!(key_bytes(&String::from("\0")), [0x00, 0xFF, 0x00, 0x00]);
    assert_eq!(key_bytes(&String::from("é")), [0xC3, 0xA9, 0x00, 0x00]);
    assert_eq!(key_bytes(&Vec::<u8>::new()), [0x00, 0x00]);
    assert_eq!(
        key_bytes(&vec![0xFFu8, 0x00, 0x00, 0x01]),
        [0xFF, 0x00, 0xFF, 0x00, 0xFF, 0x01, 0x00, 0x00]
    );
    assert_eq!(
        key_bytes(&(String::from("m"), 2u64)),
        [0x6D, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 2]
    );
    assert_eq!(
        key_bytes(&(3u64, String::new(), String::from("z"))),
        [0, 0, 0, 0, 0, 0, 0, 3, 0x00, 0x00, 0x7A, 0x00, 0x00]
    );
    assert_eq!(
        key_bytes(&Shaped::First(String::from("a"))),
        [0x00, 0x61, 0x00, 0x00]
    );
    assert_eq!(
        key_bytes(&Shaped::Second(String::from("\0"))),
        [0x01, 0x00, 0xFF, 0x00, 0x00]
    );
    assert_eq!(key_bytes(&LayerKey::Absent), [0x00]);
    assert_eq!(key_bytes(&LayerKey::Unnamed), [0x01]);
    assert_eq!(
        key_bytes(&LayerKey::Disk(String::from("d"))),
        [0x02, 0x64, 0x00, 0x00]
    );
    assert_eq!(
        key_bytes(&LayerKey::Memory(String::from("m"))),
        [0x03, 0x6D, 0x00, 0x00]
    );
    assert_eq!(
        key_bytes(&LayerKey::State(String::from("s"))),
        [0x04, 0x73, 0x00, 0x00]
    );
    assert_eq!(
        from_key_bytes::<LayerKey>(&[0x05]),
        Err(KeyUnread::Shape { tag: 5 })
    );
}

#[test]
fn bytes_that_are_no_key_are_refused_in_words() {
    assert_eq!(
        from_key_bytes::<u64>(&[1, 2, 3]),
        Err(KeyUnread::Short { left: 3 })
    );
    assert_eq!(
        from_key_bytes::<u64>(&[]),
        Err(KeyUnread::Short { left: 0 })
    );
    assert_eq!(
        from_key_bytes::<u64>(&[0; 9]),
        Err(KeyUnread::Trailing { left: 1 })
    );
    assert_eq!(from_key_bytes::<String>(&[]), Err(KeyUnread::Unended));
    assert_eq!(from_key_bytes::<String>(&[0x61]), Err(KeyUnread::Unended));
    assert_eq!(
        from_key_bytes::<String>(&[0x61, 0x00]),
        Err(KeyUnread::Unended)
    );
    assert_eq!(
        from_key_bytes::<String>(&[0x61, 0x00, 0x01, 0x00, 0x00]),
        Err(KeyUnread::Escape { after: 0x01 })
    );
    assert_eq!(
        from_key_bytes::<Vec<u8>>(&[0x00, 0xFE]),
        Err(KeyUnread::Escape { after: 0xFE })
    );
    assert_eq!(
        from_key_bytes::<String>(&[0xFF, 0x00, 0x00]),
        Err(KeyUnread::NotUtf8)
    );
    assert_eq!(
        from_key_bytes::<Vec<u8>>(&[0xFF, 0x00, 0x00]),
        Ok(vec![0xFF])
    );
    assert_eq!(
        from_key_bytes::<(String, u64)>(&[0x00, 0x00, 1]),
        Err(KeyUnread::Short { left: 1 })
    );
    assert_eq!(
        from_key_bytes::<String>(&[0x00, 0x00, 0x00, 0x00]),
        Err(KeyUnread::Trailing { left: 2 })
    );
    for error in [
        KeyUnread::Short { left: 3 },
        KeyUnread::Unended,
        KeyUnread::Escape { after: 1 },
        KeyUnread::NotUtf8,
        KeyUnread::Trailing { left: 2 },
    ] {
        assert!(!error.to_string().is_empty());
    }
}

/// The record of a row is the very bytes the whole agreed state holds for
/// it inside its kind's field, and reads back to the row.
#[test]
fn a_rows_record_is_what_the_whole_state_holds_for_it() {
    let rows = [
        account("https://one", "https://one/dir", 1),
        account("", "", 0),
        proto::AcmeAccount::default(),
    ];
    for row in rows {
        let mut state = State::from(proto::State {
            rules: 5,
            ..Default::default()
        });
        let Ok(_) = state.put::<Accounts>(row.clone());
        let whole = state.encode();
        let mut left = whole.as_slice();
        let mut held = None;
        while !left.is_empty() {
            let (number, wire) = prost::encoding::decode_key(&mut left).expect("a key");
            match number {
                24 => {
                    let length = prost::encoding::decode_varint(&mut left).expect("a length");
                    let length = usize::try_from(length).expect("a length");
                    held = Some(left[..length].to_vec());
                    left = &left[length..];
                }
                _ => prost::encoding::skip_field(wire, number, &mut left, Default::default())
                    .expect("a field"),
            }
        }
        let kept = record(&row);
        assert_eq!(Some(kept.clone()), held);
        assert_eq!(kept, row.encode_to_vec());
        assert_eq!(from_record::<proto::AcmeAccount>(&kept), Ok(row));
    }
    assert!(from_record::<proto::AcmeAccount>(&[0x0A, 0x05, 0x61]).is_err());
}

/// Which kinds held as tables are kept row by row and which are not yet:
/// printed, so that a kind that lands without its key written as bytes is
/// seen, and held to the order of the list of kinds held.
#[test]
fn the_kinds_kept_row_by_row_are_held_and_in_the_states_order() {
    let kept: Vec<&str> = Tables::FIELDS
        .iter()
        .copied()
        .filter(|field| KEPT.contains(field))
        .collect();
    let not_yet: Vec<&str> = Tables::FIELDS
        .iter()
        .copied()
        .filter(|field| !KEPT.contains(field))
        .collect();
    println!("kept row by row: {kept:?}");
    println!("held, not yet kept row by row (kept whole with the rest): {not_yet:?}");
    assert_eq!(kept, KEPT, "every kind kept is held, in the order held");
}

/// Every key type sealed in keys.rs that is no tuple has a property test.
#[test]
fn every_key_type_has_a_property_test() {
    for (leaf, name) in KEY_LEAVES {
        assert!(
            COVERED.iter().any(|(covered, _, _)| covered() == leaf()),
            "the key type {} has no property test: add it to COVERED",
            name()
        );
    }
}

/// The test kinds kept row by row stand in kept!'s list in the order
/// held!'s list has them, after the kinds of the state.
#[test]
fn every_kind_kept_stands_in_the_order_held() {
    let listed: Vec<&str> = KEPT_KEYS.iter().map(|(field, _, _)| *field).collect();
    let held: Vec<&str> = Held::FIELDS
        .iter()
        .chain(Held::TEST_FIELDS)
        .copied()
        .filter(|field| listed.contains(field))
        .collect();
    assert_eq!(listed, held);
}

/// A part appended to a kind's key leaves every key it kept unreadable as
/// the new key: each must be written again.
#[test]
fn a_part_appended_to_a_key_makes_every_old_key_unreadable() {
    let old = key_bytes(&(String::from("m"), 7u64));
    assert_eq!(
        from_key_bytes::<(String, u64, String)>(&old),
        Err(KeyUnread::Unended)
    );
    let old = key_bytes(&String::from("m"));
    assert_eq!(
        from_key_bytes::<(String, u64)>(&old),
        Err(KeyUnread::Short { left: 0 })
    );
    let old = key_bytes(&7u64);
    assert_eq!(
        from_key_bytes::<(u64, u64)>(&old),
        Err(KeyUnread::Short { left: 0 })
    );
}

/// A key of several shapes sorts as its bytes while its tags follow `Ord`;
/// a shape declared between two others with the next tag breaks that, and a
/// tag no shape has is refused.
#[test]
fn a_shapes_tag_follows_ord_and_a_shape_declared_between_breaks_it() {
    assert_eq!(
        key_bytes(&Shaped::First(String::from("z"))),
        [0x00, 0x7A, 0x00, 0x00]
    );
    assert_eq!(
        key_bytes(&Shaped::Second(String::new())),
        [0x01, 0x00, 0x00]
    );
    assert_eq!(
        from_key_bytes::<Shaped>(&[0x02, 0x00, 0x00]),
        Err(KeyUnread::Shape { tag: 2 })
    );
    assert_eq!(
        from_key_bytes::<Shaped>(&[]),
        Err(KeyUnread::Short { left: 0 })
    );
    let between = Grown::Between(String::from("a"));
    let second = Grown::Second(String::from("a"));
    assert!(between < second);
    assert!(
        key_bytes(&between) > key_bytes(&second),
        "a shape declared between, with the next tag, sorts after as bytes"
    );
    let failing = std::panic::catch_unwind(|| holds_the_format::<Grown>(1));
    assert!(failing.is_err(), "the property test finds it");
}

/// A part taken from a kind's key leaves every key it kept with bytes
/// after the new key: each must be written again.
#[test]
fn a_part_taken_from_a_key_leaves_bytes_trailing() {
    let old = key_bytes(&(String::from("m"), 7u64));
    assert_eq!(
        from_key_bytes::<String>(&old),
        Err(KeyUnread::Trailing { left: 8 })
    );
}

/// A key's type changed for one of another form leaves its old bytes
/// unreadable; a string and a run of bytes share one form and one order.
#[test]
fn a_keys_type_changed_is_refused_but_between_a_string_and_bytes() {
    assert_eq!(
        from_key_bytes::<String>(&key_bytes(&7u64)),
        Err(KeyUnread::Trailing { left: 6 })
    );
    assert_eq!(
        from_key_bytes::<u64>(&key_bytes(&String::from("ab"))),
        Err(KeyUnread::Short { left: 4 })
    );
    assert_eq!(
        from_key_bytes::<Vec<u8>>(&key_bytes(&String::from("ab"))),
        Ok(b"ab".to_vec())
    );
    assert_eq!(
        from_key_bytes::<String>(&key_bytes(&b"ab".to_vec())),
        Ok(String::from("ab"))
    );
    assert_eq!(
        from_key_bytes::<String>(&key_bytes(&vec![0xFFu8])),
        Err(KeyUnread::NotUtf8)
    );
}

/// A number of another width than eight bytes is no key's number.
#[test]
fn a_number_of_another_width_is_refused() {
    assert_eq!(
        from_key_bytes::<u64>(&7u32.to_be_bytes()),
        Err(KeyUnread::Short { left: 4 })
    );
    assert_eq!(
        from_key_bytes::<u64>(&7u128.to_be_bytes()),
        Err(KeyUnread::Trailing { left: 8 })
    );
}

/// A shape's tag changed reads old bytes as the shape that now has the tag,
/// with no error: only the test that names each tag can tell.
#[test]
fn a_shapes_tag_changed_reads_as_the_other_shape() {
    let mut old = key_bytes(&Shaped::First(String::from("a")));
    old[0] = 1;
    assert_eq!(
        from_key_bytes::<Shaped>(&old),
        Ok(Shaped::Second(String::from("a")))
    );
}

/// Two parts of one type swapped read old bytes with their meanings
/// swapped, with no error: nothing can tell.
#[test]
fn two_parts_of_one_type_swapped_read_with_their_meanings_swapped() {
    let (machine, disk) = (String::from("machine"), String::from("disk"));
    let old = key_bytes(&(machine.clone(), disk.clone()));
    let read: (String, String) = from_key_bytes(&old).expect("reads");
    let (disk_now, machine_now) = read;
    assert_eq!((disk_now, machine_now), (machine, disk));
}

/// A key type whose `Ord` changes no longer sorts as its bytes: its
/// property test finds it.
#[test]
fn a_key_types_ord_changed_is_found_by_its_property_test() {
    let first = Grown::First(String::new());
    let between = Grown::Between(String::new());
    let second = Grown::Second(String::new());
    assert!(first < between && between < second);
    assert!(key_bytes(&second) < key_bytes(&between));
    let failing = std::panic::catch_unwind(|| holds_the_format::<Grown>(2));
    assert!(failing.is_err(), "the property test finds it");
}

/// Only key_leaves!'s list, the test enum that breaks the rule of shapes and
/// the tuples seal a key type: a type sealed by a line of its own would be
/// held to no property test. The seal is private to keys.rs, which has no
/// module beside it.
#[test]
fn only_the_listed_impls_seal_a_key_type() {
    let source = include_str!("../keys.rs");
    let sealing: Vec<&str> = source
        .lines()
        .map(str::trim)
        .filter(|line| line.contains("Sealed"))
        .collect();
    assert_eq!(
        sealing,
        [
            "pub(crate) trait KeyBytes: sealed::Sealed + Ord + Sized {",
            "pub trait Sealed {}",
            "$(impl sealed::Sealed for $leaf {})+",
            "$($(#[cfg(test)] impl sealed::Sealed for $test {})+)?",
            "impl sealed::Sealed for Grown {}",
            "impl<A: sealed::Sealed, B: sealed::Sealed> sealed::Sealed for (A, B) {}",
            "impl<A: sealed::Sealed, B: sealed::Sealed, C: sealed::Sealed> sealed::Sealed for (A, B, C) {}",
        ]
    );
    let modules: Vec<&str> = source
        .lines()
        .map(str::trim_start)
        .filter(|line| line.starts_with("mod ") || line.starts_with("pub mod "))
        .collect();
    assert_eq!(modules, ["mod sealed {"]);
}

fn labelled(order: &[usize]) -> proto::Placed {
    let labels = [
        ("a", "1"),
        ("b", "2"),
        ("c", "3"),
        ("d", "4"),
        ("e", "5"),
        ("f", "6"),
    ];
    proto::Placed {
        labels: order
            .iter()
            .map(|at| (labels[*at].0.to_owned(), labels[*at].1.to_owned()))
            .collect(),
        ..Default::default()
    }
}

/// A row with a map encodes to other bytes from write to write: records are
/// compared as the rows they decode to.
#[test]
fn a_record_is_not_canonical_and_is_compared_decoded() {
    let mut seeded = Seeded(7);
    let row = labelled(&[0, 1, 2, 3, 4, 5]);
    let mut records = std::collections::BTreeSet::new();
    for _ in 0..200 {
        let mut order: Vec<usize> = (0..6).collect();
        for at in (1..order.len()).rev() {
            let other = usize::try_from(seeded.below(at as u64 + 1)).expect("a small index");
            order.swap(at, other);
        }
        let again = labelled(&order);
        assert_eq!(again, row);
        let kept = record(&again);
        assert_eq!(from_record::<proto::Placed>(&kept), Ok(row.clone()));
        records.insert(kept);
    }
    assert!(records.len() > 1, "one row, {} records", records.len());
}

/// A record cut at a field's edge, or followed by a whole field, reads as
/// another row: only the store's own framing and checksum tell. A field the
/// build does not know is dropped, and an empty record is a row of defaults.
#[test]
fn a_record_cut_at_a_fields_edge_reads_as_another_row() {
    let row = account("https://one", "d", 1);
    let kept = record(&row);
    let cut = &kept[..kept.len() - 3];
    let read = from_record::<proto::AcmeAccount>(cut).expect("reads");
    assert_ne!(read, row);
    assert_eq!(
        read,
        proto::AcmeAccount {
            issuer: String::from("https://one"),
            directory: String::from("d"),
            credentials: Vec::new(),
        }
    );
    let mut followed = kept.clone();
    followed.extend_from_slice(&[0x0A, 0x01, 0x78]);
    assert_eq!(
        from_record::<proto::AcmeAccount>(&followed)
            .expect("reads")
            .issuer,
        "x"
    );
    let mut unknown = kept.clone();
    unknown.extend_from_slice(&[0x98, 0x06, 0x01]);
    let read = from_record::<proto::AcmeAccount>(&unknown).expect("reads");
    assert_eq!(read, row);
    assert_eq!(record(&read), kept);
    assert_eq!(
        from_record::<proto::AcmeAccount>(&[]),
        Ok(proto::AcmeAccount::default())
    );
}
