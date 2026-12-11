use super::{Accounts, State, account, cost_of};
use crate::proto;
use crate::state::Held;
use crate::state::table::Cost;
use crate::state::{Counted, Derived, LayerRef};

#[test]
fn a_count_says_how_many_rows_stand_for_each_value_and_forgets_one_at_zero() {
    let mut counted = Counted::<String>::default();
    counted.add("a".into());
    counted.add("a".into());
    counted.add("b".into());
    assert_eq!(
        (counted.count(&"a".into()), counted.count(&"b".into())),
        (2, 1)
    );
    counted.take(&"a".into());
    counted.take(&"b".into());
    assert_eq!(counted.count(&"a".into()), 1);
    assert!(!counted.holds(&"b".into()), "a value at zero is gone");
    assert_eq!(counted.len(), 1);
    counted.moved(Some("a".into()), Some("c".into()));
    assert_eq!(
        counted
            .values()
            .map(|(value, count)| (value.clone(), count))
            .collect::<Vec<_>>(),
        [(String::from("c"), 1)]
    );
}

#[test]
#[should_panic(expected = "no row stood for")]
fn a_count_taken_from_a_value_no_row_stood_for_is_a_fault() {
    Counted::<String>::default().take(&"a".into());
}

/// Rolls the dice of a random run.
pub(super) struct Dice(u64);

impl Dice {
    pub(super) fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}

/// The proof every kind that feeds [`Derived`] runs: a random run of puts
/// and deletes of rows `row` makes (a quarter of them deletes of a made
/// row's key), where after every write what the writes fed equals what the
/// state's bytes build again when taken in and what `model` says its rows
/// make, worked out from them by the test's own reckoning; versions held
/// along the way keep what they had. A model that makes nothing at every
/// step fails it, so a kind whose feeding is left out cannot pass.
pub(super) fn fed_is_built_again<K: Held>(
    steps: u32,
    mut row: impl FnMut(&mut Dice) -> K::Row,
    model: impl Fn(&State) -> Derived,
) {
    let mut made_something = false;
    let mut state = State::from(proto::State::default());
    let mut dice = Dice(0x2545_f491_4f6c_dd1d);
    let mut versions = Vec::new();
    for step in 0..steps {
        let made = row(&mut dice);
        if dice.roll(4) == 0 {
            state.delete::<K>(&K::key(&made));
        } else {
            let _ = state.put::<K>(made);
        }
        let taken_in = State::decode(&state.encode()).expect("read");
        assert_eq!(
            taken_in.derived(),
            state.derived(),
            "step {step}: what the writes fed is not what the bytes build again"
        );
        let wanted = model(&state);
        made_something |= wanted != Derived::default();
        assert_eq!(
            *state.derived(),
            wanted,
            "step {step}: fed as the model says"
        );
        if step % 250 == 0 {
            versions.push((state.clone(), taken_in.derived().clone(), step));
        }
    }
    for (version, built, step) in &versions {
        assert_eq!(
            version.derived(),
            built,
            "the version held since step {step}"
        );
    }
    assert!(made_something, "the model made nothing at any step");
}

#[test]
fn what_the_accounts_feed_is_what_their_rows_make_after_every_write() {
    fed_is_built_again::<Accounts>(
        2_000,
        |dice| {
            account(
                &format!("i{}", dice.roll(30)),
                &format!("d{}", dice.roll(5)),
                1,
            )
        },
        |state| {
            let mut wanted = Derived::default();
            for row in state.table::<Accounts>().ordered_rows() {
                wanted.directories.add(row.directory.clone());
            }
            wanted
        },
    );
}

#[test]
fn asking_a_count_reads_one_value_and_listing_it_walks_it() {
    let mut state = State::from(proto::State::default());
    for n in 0..20u8 {
        let Ok(_) = state.put::<Accounts>(account(&format!("i{n}"), &format!("d{}", n % 4), n));
    }
    let asked = cost_of(|| {
        assert_eq!(state.derived().directories.count(&"d1".into()), 5);
    });
    assert!(asked.fits(1, 0), "{asked:?}");
    let listed = cost_of(|| {
        assert_eq!(state.derived().directories.values().count(), 4);
    });
    assert!(!listed.fits(100, 0), "{listed:?}");
}

#[test]
fn no_layer_is_referenced_until_a_kind_that_refers_to_layers_feeds_them() {
    let state = State::from(proto::State::default());
    let disk = proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::Disk("d".into())),
    };
    assert!(!state.derived().referenced(&disk));
    assert_eq!(LayerRef::of(&disk), Some(LayerRef::Disk("d".into())));
    assert_eq!(LayerRef::of(&proto::StoredLayerName::default()), None);
    assert!(state.derived().layers().is_empty());
}

#[test]
fn taking_a_state_in_is_counted_as_nothing_of_a_change() {
    let mut state = State::from(proto::State::default());
    for n in 0..3u8 {
        let Ok(_) = state.put::<Accounts>(account(&format!("i{n}"), "d", n));
    }
    let bytes = state.encode();
    let given = cost_of(|| {
        let _ = State::from(proto::State::default());
    });
    assert_eq!(given, Cost::default(), "a state given without its tables");
    let read = cost_of(|| {
        let _ = State::decode(&bytes).expect("read");
    });
    assert_eq!(read, Cost::default(), "a state read from its bytes");
}

#[test]
fn a_copy_of_a_state_copies_nothing_of_what_is_derived() {
    let mut state = State::from(proto::State::default());
    for n in 0..1_000u32 {
        let Ok(_) = state.put::<Accounts>(account(&format!("i{n}"), &format!("d{}", n % 100), 1));
    }
    assert_eq!(state.derived().directories.len(), 100);
    let copied = crate::state::tests::allocations::counted(|| {
        let copy = state.clone();
        assert_eq!(copy.derived().directories.len(), 100);
    });
    assert_eq!(copied, 0, "a copy shares its tables and what is derived");
}

#[test]
fn a_write_whose_feeding_panics_leaves_the_state_as_it_was() {
    let mut state = State::from(proto::State::default());
    for issuer in ["a", "b"] {
        let Ok(_) = state.put::<Accounts>(account(issuer, "d", 1));
    }
    let _ = state.take_touched();
    let before = state.clone();
    state.test_derived_mut(&super::ONLY).directories = Counted::default();
    let emptied = state.derived().clone();
    for write in [
        (|state: &mut State| {
            state.delete::<Accounts>(&"a".into());
        }) as fn(&mut State),
        |state| {
            let _ = state.put::<Accounts>(account("a", "e", 2));
        },
    ] {
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| write(&mut state)));
        assert!(
            panicked.is_err(),
            "feeding takes from a value it never added"
        );
        assert_eq!(state, before, "the rows");
        assert_eq!(*state.derived(), emptied, "what is derived");
        assert!(state.take_touched().is_empty(), "nothing touched");
    }
}
