//! The kinds held only in the state's own tests, in the test part of
//! `held!`'s list: held in memory and never written, so a state taken in
//! has none of their rows. One is a table with a unique index that feeds;
//! the other a list keyed by place, which is not a table and not a kind.

use super::super::keys::{KeptRows, NotHeld};
use super::{State, account};
use crate::proto;
use crate::state::{Counted, Derived, Feeds, Field, Holding, Kind, Registered, Unreadable};

/// Accounts whose directory is unique, feeding the directories they name.
pub(in crate::state) struct Clashing;

impl Field for Clashing {
    const FIELD: &'static str = "clashing";
    type Key = String;
    type Row = proto::AcmeAccount;
}

impl Kind for Clashing {
    type Indexes = ClashingIndexes;

    fn key(row: &proto::AcmeAccount) -> String {
        row.issuer.clone()
    }

    /// Of two rows of an issuer the later is taken in, as a map's entries
    /// are, in issuer order.
    fn taken_in(rows: Vec<proto::AcmeAccount>) -> Vec<proto::AcmeAccount> {
        let mut last = std::collections::BTreeMap::new();
        for row in rows {
            last.insert(row.issuer.clone(), row);
        }
        last.into_values().collect()
    }
}

crate::index!(pub(in crate::state) unique ClashingDirectory on Clashing: String = |row| Some(row.directory.clone()));
crate::indexes!(pub(in crate::state) ClashingIndexes for Clashing { ; unique ClashingDirectory });

impl Feeds for Clashing {
    fn feed(derived: &mut Derived, before: Option<&Self::Row>, after: Option<&Self::Row>) {
        derived.directories.moved(
            before.map(|row| row.directory.clone()),
            after.map(|row| row.directory.clone()),
        );
    }
}

/// Places by their number in a list: rows go on at the end or are set where
/// they are, and a row's key is its place, which it carries (a segment's
/// `at`), so the kind has no key to work out and is no [`Kind`].
#[derive(Debug, Clone, Default, PartialEq)]
pub(in crate::state) struct Numbered;

impl Field for Numbered {
    const FIELD: &'static str = "numbered";
    type Key = u64;
    type Row = proto::Segment;
}

impl Feeds for Numbered {
    fn feed(derived: &mut Derived, before: Option<&Self::Row>, after: Option<&Self::Row>) {
        derived.directories.moved(
            before.map(|row| row.on.clone()),
            after.map(|row| row.on.clone()),
        );
    }
}

/// A list of rows keyed by their place: a holding that is not a table.
#[derive(Debug, Clone, Default, PartialEq)]
pub(in crate::state) struct Positions<K: Field> {
    rows: Vec<K::Row>,
}

impl Holding for Positions<Numbered> {
    type Kind = Numbered;

    fn of(
        rows: impl Iterator<Item = Result<proto::Segment, Unreadable>>,
    ) -> Result<Self, Unreadable> {
        Ok(Self {
            rows: rows.collect::<Result<_, _>>()?,
        })
    }

    fn rows(&self) -> impl Iterator<Item = &proto::Segment> {
        self.rows.iter()
    }

    fn len(&self) -> usize {
        self.rows.len()
    }

    fn held(&self, key: &u64) -> Option<&proto::Segment> {
        self.rows.get(usize::try_from(*key).ok()?)
    }

    fn place(&self, key: &u64) -> Option<u64> {
        self.held(key).map(|_| *key)
    }

    fn alike_but_at(&self, other: &Self, key: &u64) -> bool {
        let but = |rows: &[proto::Segment]| {
            rows.iter()
                .enumerate()
                .filter(|(at, _)| u64::try_from(*at).ok() != Some(*key))
                .map(|(_, row)| row.clone())
                .collect::<Vec<_>>()
        };
        but(&self.rows) == but(&other.rows)
    }

    fn stand_by_key(&mut self) {}

    fn put_again(_: &mut State, _: &[usize]) -> bool {
        false
    }
}

impl KeptRows for Positions<Numbered> {
    fn keyed(&self) -> impl Iterator<Item = (u64, &proto::Segment)> {
        (0..).zip(self.rows.iter())
    }

    fn from_keyed(rows: Vec<(u64, proto::Segment)>) -> Result<Self, NotHeld> {
        let mut held = Vec::with_capacity(rows.len());
        for (at, (key, row)) in (0..).zip(rows) {
            if key != at {
                return Err(NotHeld::Hole { at });
            }
            held.push(row);
        }
        Ok(Self { rows: held })
    }
}

fn place(at: u64, on: &str) -> proto::Segment {
    proto::Segment {
        on: String::from(on),
        at,
        ..Default::default()
    }
}

/// A row put on at the end, through the state's write.
pub(in crate::state) fn append(state: &mut State, on: &str) {
    let at = Numbered::holding(state.test_tables(&super::ONLY)).len() as u64;
    state.write::<Numbered>(at, Some(place(at, on)), |holding, row| {
        holding.rows.push(row?);
        Some((at, None))
    });
}

/// The row at `at` set anew, through the state's write.
pub(in crate::state) fn set(state: &mut State, at: u64, on: &str) -> Option<proto::Segment> {
    state.write::<Numbered>(at, Some(place(at, on)), |holding, row| {
        let held = holding.rows.get_mut(usize::try_from(at).ok()?)?;
        Some((at, Some(std::mem::replace(held, row?))))
    })
}

fn directories(state: &State) -> Vec<(String, u64)> {
    state
        .derived()
        .directories
        .values()
        .map(|(value, count)| (value.clone(), count))
        .collect()
}

#[test]
fn a_put_the_table_refuses_leaves_the_rows_what_is_derived_and_touched_as_they_were() {
    let mut state = State::from(proto::State::default());
    assert!(state.put::<Clashing>(account("a", "d", 1)).is_ok());
    let _ = state.take_touched();
    let before = state.clone();
    let derived = state.derived().clone();
    assert!(
        state.put::<Clashing>(account("b", "d", 2)).is_err(),
        "another issuer with the same directory"
    );
    assert!(
        state.table::<Clashing>() == before.table::<Clashing>(),
        "the rows"
    );
    assert_eq!(*state.derived(), derived, "what is derived");
    assert!(state.take_touched().is_empty(), "nothing touched");
    assert_eq!(directories(&state), [(String::from("d"), 1)]);
}

#[test]
fn a_list_keyed_by_place_joins_the_state_and_feeds_from_its_own_writes() {
    let mut state = State::from(proto::State::default());
    for on in ["x", "y", "x"] {
        append(&mut state, on);
        assert_eq!(
            *state.derived(),
            state.test_tables(&super::ONLY).derived(),
            "fed as built again"
        );
    }
    assert_eq!(
        directories(&state),
        [(String::from("x"), 2), (String::from("y"), 1)]
    );
    let _ = state.take_touched();
    assert_eq!(set(&mut state, 1, "z"), Some(place(1, "y")));
    assert_eq!(
        *state.derived(),
        state.test_tables(&super::ONLY).derived(),
        "fed as built again"
    );
    assert_eq!(
        directories(&state),
        [(String::from("x"), 2), (String::from("z"), 1)]
    );
    let touched = state.take_touched();
    assert_eq!(touched.kinds().collect::<Vec<_>>(), ["numbered"]);
    assert!(
        matches!(touched.of::<Numbered>(), Some(crate::state::Rows::Changed(changed)) if changed.len() == 1),
        "the one place set: {touched:?}"
    );
    let derived = state.derived().clone();
    assert_eq!(
        set(&mut state, 9, "w"),
        None,
        "no row at 9: nothing written"
    );
    assert!(state.take_touched().is_empty());
    assert_eq!(*state.derived(), derived, "nor fed");
    assert_eq!(
        state.rows_of("numbered"),
        None,
        "a test kind has no field of the state"
    );
    let before = state.clone();
    state.test_derived_mut(&super::ONLY).directories = Counted::default();
    let emptied = state.derived().clone();
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        set(&mut state, 0, "v");
    }));
    assert!(
        panicked.is_err(),
        "feeding takes from a value it never added"
    );
    assert!(
        Numbered::holding(state.test_tables(&super::ONLY))
            == Numbered::holding(before.test_tables(&super::ONLY)),
        "the rows"
    );
    assert_eq!(*state.derived(), emptied, "what is derived");
    assert!(state.take_touched().is_empty(), "nothing touched");
}

/// A write whose closure writes its copy and then answers that it wrote
/// nothing, or panics, leaves the holding, what is derived and what is
/// touched as they were.
#[test]
fn a_write_that_says_it_wrote_nothing_or_panics_changes_nothing() {
    let mut state = State::from(proto::State::default());
    append(&mut state, "x");
    let _ = state.take_touched();
    let before = state.clone();
    let derived = state.derived().clone();
    let unchanged = |state: &mut State, what: &str| {
        assert!(
            Numbered::holding(state.test_tables(&super::ONLY))
                == Numbered::holding(before.test_tables(&super::ONLY)),
            "{what}: the rows"
        );
        assert_eq!(*state.derived(), derived, "{what}: what is derived");
        assert!(state.take_touched().is_empty(), "{what}: nothing touched");
    };
    let said_nothing = state.write::<Numbered>(0, Some(place(0, "y")), |holding, row| {
        holding.rows[0] = row?;
        None
    });
    assert_eq!(said_nothing, None);
    unchanged(&mut state, "answered None");
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        state.write::<Numbered>(0, Some(place(0, "z")), |holding, row| {
            holding.rows[0] = row.expect("a row");
            panic!("after writing");
        });
    }));
    assert!(panicked.is_err());
    unchanged(&mut state, "panicked");
}

#[test]
fn a_table_takes_its_rows_in_as_its_kind_works_them_out() {
    let rows = [
        account("b", "d1", 1),
        account("a", "d2", 2),
        account("b", "d3", 3),
    ];
    let table =
        <crate::state::Table<Clashing> as Holding>::of(rows.into_iter().map(Ok)).expect("taken in");
    let issuers: Vec<(String, String)> = table
        .in_order()
        .map(|row| (row.issuer.clone(), row.directory.clone()))
        .collect();
    assert_eq!(
        issuers,
        [
            (String::from("a"), String::from("d2")),
            (String::from("b"), String::from("d3"))
        ],
        "the later of two rows of an issuer, in issuer order"
    );
}

#[test]
fn the_test_kinds_are_no_part_of_a_state_s_equality_its_differences_or_its_taking_in() {
    let plain = State::from(proto::State::default());
    let mut held = plain.clone();
    append(&mut held, "x");
    assert!(held.put::<Clashing>(account("a", "d", 1)).is_ok());
    assert!(held == plain, "the test kinds' rows are no part of ==");
    assert_eq!(held.differing_tables(&plain), Vec::<&str>::new());
    assert_eq!(held.encode(), plain.encode(), "nor of the bytes");
    let mut taken_in = State::decode(&held.encode()).expect("read");
    assert!(taken_in == held, "a state is its own round trip");
    assert_eq!(
        taken_in.take_touched().kinds().collect::<Vec<_>>(),
        crate::state::Tables::FIELDS,
        "taking a state in marks the kinds of the list whole, no test kind"
    );
}

#[test]
fn a_write_that_wrote_elsewhere_than_at_its_key_changes_nothing_whatever_it_answers() {
    let mut state = State::from(proto::State::default());
    append(&mut state, "x");
    let _ = state.take_touched();
    let before = state.clone();
    let derived = state.derived().clone();
    for answers_what_it_replaced in [true, false] {
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            state.write::<Numbered>(5, Some(place(5, "w")), |holding, row| {
                let replaced = std::mem::replace(&mut holding.rows[0], row?);
                Some((0, answers_what_it_replaced.then_some(replaced)))
            });
        }));
        assert!(
            panicked.is_err(),
            "a write at place 0 for key 5, answering what it replaced: {answers_what_it_replaced}"
        );
        assert!(
            Numbered::holding(state.test_tables(&super::ONLY))
                == Numbered::holding(before.test_tables(&super::ONLY)),
            "the rows"
        );
        assert_eq!(*state.derived(), derived, "what is derived");
        assert!(state.take_touched().is_empty(), "nothing touched");
    }
}

/// A write through `write` on a state holding the places "x" and "y":
/// whether it panicked, and whether the state, what is derived and what is
/// touched are as they were.
fn refused(
    key: u64,
    write: impl FnOnce(
        &mut Positions<Numbered>,
        Option<proto::Segment>,
    ) -> Option<(u64, Option<proto::Segment>)>,
) -> (bool, bool) {
    let mut state = State::from(proto::State::default());
    append(&mut state, "x");
    append(&mut state, "y");
    let _ = state.take_touched();
    let before = state.clone();
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        state.write::<Numbered>(key, Some(place(key, "z")), write);
    }))
    .is_err();
    let unchanged = Numbered::holding(state.test_tables(&super::ONLY))
        == Numbered::holding(before.test_tables(&super::ONLY))
        && state.derived() == before.derived()
        && state.take_touched().is_empty();
    (panicked, unchanged)
}

#[test]
fn a_write_at_its_key_that_also_writes_another_place_is_refused_in_a_build_with_debug_assertions() {
    let found = refused(2, |holding, row| {
        holding.rows.push(row?);
        holding.rows[0].on = String::from("elsewhere");
        Some((2, None))
    });
    assert_eq!(
        found,
        (cfg!(debug_assertions), cfg!(debug_assertions)),
        "(panicked, left as it was)"
    );
}

#[test]
fn a_write_at_its_key_that_answers_another_place_is_refused_in_a_build_with_debug_assertions() {
    let found = refused(2, |holding, row| {
        holding.rows.push(row?);
        Some((99, None))
    });
    assert_eq!(
        found,
        (cfg!(debug_assertions), cfg!(debug_assertions)),
        "(panicked, left as it was)"
    );
    assert_eq!(
        refused(2, |holding, row| {
            holding.rows.push(row?);
            Some((2, None))
        }),
        (false, false),
        "the same write answering its place is made"
    );
}

#[test]
fn a_write_that_leaves_another_row_at_its_key_than_the_one_given_is_refused_in_every_build() {
    let found = refused(0, |holding, _| {
        let before = std::mem::replace(&mut holding.rows[0], place(0, "other"));
        Some((0, Some(before)))
    });
    assert_eq!(found, (true, true), "(panicked, left as it was)");
}

#[test]
fn a_table_is_alike_but_at_a_key_only_with_the_same_rows_at_the_same_places_elsewhere() {
    let mut table = crate::state::Table::<Clashing>::default();
    for n in 0..5 {
        assert!(
            table
                .put(account(&format!("i{n}"), &format!("d{n}"), 1))
                .is_ok()
        );
    }
    let key = String::from("i2");
    let mut written = table.clone();
    assert!(written.put(account("i2", "d-new", 1)).is_ok());
    assert!(written.alike_but_at(&table, &key), "the key's row alone");
    assert!(
        !written.alike_but_at(&table, &String::from("i3")),
        "another key's row changed"
    );
    let mut moved = written.clone();
    let _ = moved.delete(&String::from("i0"));
    assert!(moved.put(account("i0", "d0", 1)).is_ok());
    assert!(
        !moved.alike_but_at(&table, &key),
        "a row of another key taken out and put back stands at another place"
    );
    let mut grown = table.clone();
    assert!(grown.put(account("i9", "d9", 1)).is_ok());
    assert!(grown.alike_but_at(&table, &String::from("i9")));
    assert!(
        !grown.alike_but_at(&table, &key),
        "a row added at another key"
    );
}

#[test]
fn a_write_through_a_table_allocates_a_bounded_number_of_nodes_whatever_its_size() {
    let mut allocated = Vec::new();
    for rows in [10u32, 10_000] {
        let mut state = State::from(proto::State::default());
        for n in 0..rows {
            assert!(
                state
                    .put::<Clashing>(account(&format!("i{n}"), &format!("d{n}"), 1))
                    .is_ok()
            );
        }
        let row = account("new", "d-new", 1);
        allocated.push(super::allocations::counted(|| {
            state.write::<Clashing>(String::from("new"), Some(row.clone()), |table, row| {
                table.put(row?).ok()
            });
        }));
    }
    assert!(
        allocated[1] <= allocated[0] * 3 && allocated[1] < 300,
        "allocations at 10 and 10,000 rows: {allocated:?}"
    );
}
