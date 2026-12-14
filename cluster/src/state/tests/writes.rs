use std::cell::Cell;
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

use super::{Accounts, Field, Kind, Rows, State, Table, account, around, cost_of, written};
use crate::proto;
use crate::state::{Touched, Written};

fn read(accounts: Vec<proto::AcmeAccount>) -> State {
    State::decode(&written(around(), accounts)).expect("read")
}

/// The rows by key: every table stands by key from the fifth rules, and
/// has no places.
fn placed(state: &State) -> Vec<(String, proto::AcmeAccount)> {
    state
        .table::<Accounts>()
        .in_order()
        .map(|row| (Accounts::key(row), row.clone()))
        .collect()
}

/// A copy of the rows before, kept by key, with what the writes touched
/// applied to it and nothing else.
fn followed(before: &State, touched: &Touched) -> Vec<(String, proto::AcmeAccount)> {
    let mut kept: BTreeMap<String, proto::AcmeAccount> = placed(before).into_iter().collect();
    for (key, wrote) in changed(touched) {
        match &wrote.after {
            Some(made) => {
                kept.insert(key, made.row.clone());
            }
            None => {
                kept.remove(&key);
            }
        }
    }
    kept.into_iter().collect()
}

fn changed(touched: &Touched) -> Written<Accounts> {
    match touched.of::<Accounts>() {
        None => BTreeMap::new(),
        Some(Rows::Changed(changed)) => changed.clone(),
        Some(Rows::Whole) => panic!("a copy is never taken in whole"),
    }
}

#[test]
fn a_copy_kept_by_place_follows_the_writes_by_what_they_touched_alone() {
    let before = read(
        ["a", "b", "c", "d"]
            .into_iter()
            .map(|issuer| account(issuer, "x", 1))
            .collect(),
    );
    let mut after = before.clone();
    let Ok(_) = after.put::<Accounts>(account("a", "x", 2));
    after.delete::<Accounts>(&"b".into());
    let Ok(_) = after.put::<Accounts>(account("b", "x", 3));
    after.delete::<Accounts>(&"c".into());
    let Ok(_) = after.put::<Accounts>(account("e", "x", 4));
    let Ok(_) = after.put::<Accounts>(account("d", "x", 5));
    let Ok(_) = after.put::<Accounts>(account("d", "x", 1));
    let touched = after.take_touched();
    assert_eq!(
        changed(&touched).keys().collect::<Vec<_>>(),
        ["a", "b", "c", "e"],
        "d, put back as it was, is not touched"
    );
    assert_eq!(followed(&before, &touched), placed(&after));
}

#[test]
fn what_came_back_to_what_it_was_is_not_touched() {
    let mut state = read(vec![account("a", "x", 1)]).clone();
    for n in 0..10_000u32 {
        let Ok(_) = state.put::<Accounts>(account(&format!("i{n}"), "x", 1));
        state.delete::<Accounts>(&format!("i{n}"));
    }
    let Ok(_) = state.put::<Accounts>(account("a", "x", 2));
    let Ok(_) = state.put::<Accounts>(account("a", "x", 1));
    assert!(
        state.take_touched().is_empty(),
        "ten thousand rows made and taken out and a row put back as it was leave nothing"
    );
}

#[test]
fn a_call_s_cost_is_what_it_did_and_nothing_else() {
    let state = read(
        (0..50u8)
            .map(|n| account(&format!("i{n}"), "x", n))
            .collect(),
    );
    let copy = state.clone();
    for _ in 0..5 {
        let _ = state.table::<Accounts>().get(&"i1".into());
    }
    let alone = cost_of(|| {
        std::thread::scope(|threads| {
            threads.spawn(|| {
                for _ in 0..5 {
                    let _ = copy.table::<Accounts>().get(&"i2".into());
                }
            });
        });
        let _ = state.table::<Accounts>().get(&"i3".into());
    });
    assert_eq!(
        alone.read, 1,
        "not the reads before it, nor another thread's through a copy"
    );
    let outer = cost_of(|| {
        let _ = state.table::<Accounts>().get(&"i4".into());
        let inner = cost_of(|| {
            let _ = copy.table::<Accounts>().get(&"i5".into());
        });
        assert_eq!(inner.read, 1, "the inner call's own");
    });
    assert_eq!(outer.read, 2, "the outer call's, the inner one's in it");
    let counts: Vec<u64> = std::thread::scope(|threads| {
        let running: Vec<_> = (1..=4u64)
            .map(|reads| {
                let state = &state;
                threads.spawn(move || {
                    cost_of(|| {
                        for _ in 0..reads * 1_000 {
                            let _ = state.table::<Accounts>().get(&"i6".into());
                        }
                    })
                    .read
                })
            })
            .collect();
        running
            .into_iter()
            .map(|thread| thread.join().expect("counted"))
            .collect()
    });
    assert_eq!(
        counts,
        [1_000, 2_000, 3_000, 4_000],
        "four threads counting at once, each its own"
    );
}

thread_local! {
    static PANICS: Cell<bool> = const { Cell::new(false) };
}

struct PanickingKind;

impl Field for PanickingKind {
    const FIELD: &'static str = "accounts";
    type Key = String;
    type Row = proto::AcmeAccount;
}

impl Kind for PanickingKind {
    type Indexes = PanickingIndexes;

    fn key(row: &proto::AcmeAccount) -> String {
        row.issuer.clone()
    }
}

crate::index!(Directory on PanickingKind: String = |row| Some(row.directory.clone()));
crate::index!(Panicking on PanickingKind: u8 = |row| {
    assert!(!PANICS.get(), "the declaration panics");
    row.credentials.first().copied()
});
crate::indexes!(PanickingIndexes for PanickingKind { Directory, Panicking });

fn whole(table: &Table<PanickingKind>) -> impl PartialEq + std::fmt::Debug + use<> {
    (
        table
            .placed()
            .map(|(at, row)| (at, row.clone()))
            .collect::<Vec<_>>(),
        table.entries::<Directory>(),
        table.entries::<Panicking>(),
    )
}

#[test]
fn a_write_whose_declaration_panics_changes_nothing() {
    let mut table = Table::<PanickingKind>::default();
    for (issuer, directory, credential) in [("a", "x", 1), ("b", "y", 2)] {
        table
            .put(account(issuer, directory, credential))
            .expect("put");
    }
    let held = whole(&table);
    PANICS.set(true);
    for (what, write) in [
        (
            "a row put in place",
            Box::new(|table: &mut Table<PanickingKind>| {
                let _ = table.put(account("a", "z", 3));
            }) as Box<dyn Fn(&mut Table<PanickingKind>)>,
        ),
        (
            "a new row",
            Box::new(|table: &mut Table<PanickingKind>| {
                let _ = table.put(account("c", "z", 3));
            }),
        ),
        (
            "a row taken out",
            Box::new(|table: &mut Table<PanickingKind>| {
                let _ = table.delete(&"b".into());
            }),
        ),
    ] {
        let panicked = catch_unwind(AssertUnwindSafe(|| write(&mut table)));
        assert!(panicked.is_err(), "{what}: the declaration panicked");
        assert_eq!(whole(&table), held, "{what}: nothing changed");
    }
    PANICS.set(false);
    let (at, _) = table.put(account("c", "z", 3)).expect("put");
    assert_eq!(
        at, 2,
        "the place a panicked put did not take is the next one"
    );
    assert_eq!(
        table.entries::<Panicking>(),
        [
            (1, vec!["a".into()]),
            (2, vec!["b".into()]),
            (3, vec!["c".into()])
        ],
        "the indexes agree with the rows"
    );
}

#[test]
fn comparing_writing_or_showing_a_table_costs_a_walk_of_it() {
    let state = read(vec![account("a", "x", 1), account("b", "x", 2)]);
    let copy = state.clone();
    for (what, cost) in [
        ("a compare", cost_of(|| assert!(state == copy))),
        (
            "an encode",
            cost_of(|| {
                let _ = state.encode();
            }),
        ),
        (
            "a Debug",
            cost_of(|| {
                let _ = format!("{:?}", state.table::<Accounts>());
            }),
        ),
    ] {
        assert!(!cost.fits(100, 0), "{what} walks the kind: {cost:?}");
    }
}

#[test]
fn an_update_that_leaves_the_row_as_it_was_writes_nothing_and_notes_nothing() {
    let mut state = read(vec![account("a", "x", 1), account("b", "x", 2)]);
    drop(state.take_touched());
    let before = state.clone();
    let mut given = None;
    let cost = cost_of(|| {
        given = state.update::<Accounts, _>(&"a".into(), |row| row.credentials.len());
    });
    assert_eq!(given, Some(Ok(1)), "what the change gave");
    assert_eq!((cost.read, cost.written), (1, 0), "a get, and no put");
    assert!(state.take_touched().is_empty());
    assert_eq!(state, before);
    let reset = state.update::<Accounts, _>(&"b".into(), |row| {
        row.credentials = vec![9];
        row.credentials = vec![2];
    });
    assert_eq!(reset, Some(Ok(())));
    assert!(
        state.take_touched().is_empty(),
        "changed and changed back within the change: as it was"
    );
}

#[test]
fn an_update_is_noted_once_and_keeps_the_row_s_place() {
    let mut state = read(vec![
        account("a", "x", 1),
        account("b", "x", 2),
        account("c", "x", 3),
    ]);
    drop(state.take_touched());
    let before = state.clone();
    for credential in [5, 6] {
        let done =
            state.update::<Accounts, _>(&"b".into(), |row| row.credentials = vec![credential]);
        assert_eq!(done, Some(Ok(())));
    }
    let touched = state.take_touched();
    let changed = changed(&touched);
    assert_eq!(changed.len(), 1, "one key noted: {changed:?}");
    let wrote = &changed["b"];
    assert_eq!(
        (
            wrote
                .before
                .as_ref()
                .map(|placed| placed.row.credentials.clone()),
            wrote
                .after
                .as_ref()
                .map(|placed| placed.row.credentials.clone()),
        ),
        (Some(vec![2]), Some(vec![6])),
        "from the row before the first update to the row after the last"
    );
    assert_eq!(followed(&before, &touched), placed(&state));
}

#[test]
fn an_update_of_a_key_without_a_row_runs_nothing() {
    let mut state = read(vec![account("a", "x", 1)]);
    drop(state.take_touched());
    let ran = Cell::new(false);
    let given = state.update::<Accounts, _>(&"nobody".into(), |_| ran.set(true));
    assert_eq!(given, None);
    assert!(!ran.get());
    assert!(state.take_touched().is_empty());
}

#[test]
fn an_update_that_changes_the_row_s_key_panics_and_changes_nothing() {
    let mut state = read(vec![account("a", "x", 1)]);
    drop(state.take_touched());
    let before = state.clone();
    let renamed = catch_unwind(AssertUnwindSafe(|| {
        state.update::<Accounts, _>(&"a".into(), |row| row.issuer = String::from("z"))
    }));
    assert!(renamed.is_err());
    assert_eq!(state, before);
    assert!(state.take_touched().is_empty());
}

#[test]
fn an_update_whose_change_panics_leaves_the_state_as_it_was() {
    let mut state = read(vec![account("a", "x", 1), account("b", "x", 2)]);
    drop(state.take_touched());
    let before = state.clone();
    let midway = catch_unwind(AssertUnwindSafe(|| {
        state.update::<Accounts, ()>(&"a".into(), |row| {
            row.credentials = vec![9];
            panic!("the change stops midway");
        })
    }));
    assert!(midway.is_err());
    assert_eq!(state, before, "the rows and their places");
    assert!(state.take_touched().is_empty(), "and nothing noted");
}
