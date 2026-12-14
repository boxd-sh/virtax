use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use fjall::{Database, KeyspaceCreateOptions};
use openraft::BasicNode;
use openraft::type_config::alias::{
    CommittedLeaderIdOf, LogIdOf, MembershipOf, StoredMembershipOf,
};
use openraft::vote::RaftLeaderId;

use super::super::keeper::{
    JOURNAL, Keeper, KeptAt, META, POSITION_FORM, REST_FORM, StoreUnreadable,
};
use super::super::keys::Kept;
use super::super::keys::{EachKept, KEPT, KeptRows, NotHeld, each_kept, key_bytes, record};
use super::super::{Accounts, Placed, Rows, State, Touched, Wrote as Noted};
use super::account;
use super::holdings::{Clashing, Numbered, append, set};
use super::keys::Seeded;
use crate::proto;
use crate::raft::Types;

fn at(index: u64) -> KeptAt {
    KeptAt {
        applied: Some(LogIdOf::<Types>::new(
            CommittedLeaderIdOf::<Types>::new(2, 5),
            index,
        )),
        membership: Default::default(),
    }
}

fn start() -> State {
    State::from(proto::State {
        rules: 4,
        ..Default::default()
    })
}

/// One write of a kind kept row by row, drawn from `seeded`: a put, a put
/// of a key held, a delete, a delete then a put back of the same row, or a
/// row of the list set anew or put on at its end.
fn write(state: &mut State, seeded: &mut Seeded) {
    let issuer = format!("i{}", seeded.below(6));
    let directory = format!("d{}", seeded.below(4));
    let credential = u8::try_from(seeded.below(3)).expect("a byte");
    match seeded.below(9) {
        0 | 1 => {
            let Ok(_) = state.put::<Accounts>(account(&issuer, &directory, credential));
        }
        2 => {
            state.delete::<Accounts>(&issuer);
        }
        3 => {
            if let Some(row) = state.delete::<Accounts>(&issuer) {
                let Ok(_) = state.put::<Accounts>(row);
            }
        }
        4 => {
            let _ = state.put::<Clashing>(account(&issuer, &directory, credential));
        }
        5 => {
            state.delete::<Clashing>(&issuer);
        }
        6 => append(state, &directory),
        _ => {
            let listed = state.holding::<Numbered>().keyed().count() as u64;
            if listed > 0 {
                set(state, seeded.below(listed), &directory);
            }
        }
    }
}

/// The kinds kept row by row whose rows differ between two states, each
/// row compared decoded, by key, whatever order its holding has.
struct Differing<'a> {
    one: &'a State,
    two: &'a State,
    fields: Vec<&'static str>,
}

impl EachKept for Differing<'_> {
    type Error = std::convert::Infallible;

    fn kind<K: Kept>(&mut self) -> Result<(), Self::Error> {
        let rows = |state: &State| -> BTreeMap<Vec<u8>, K::Row> {
            state
                .holding::<K>()
                .keyed()
                .map(|(key, row)| (key_bytes(&key), row.clone()))
                .collect()
        };
        if rows(self.one) != rows(self.two) {
            self.fields.push(K::FIELD);
        }
        Ok(())
    }
}

fn differing(one: &State, two: &State) -> Vec<&'static str> {
    let mut differing = Differing {
        one,
        two,
        fields: Vec::new(),
    };
    let Ok(()) = each_kept(&mut differing);
    if one.rest() != two.rest() {
        differing.fields.push("the rest");
    }
    differing.fields
}

/// How many rows `touched` names for the kinds kept row by row.
struct Counting<'a> {
    touched: &'a Touched,
    rows: u64,
}

impl EachKept for Counting<'_> {
    type Error = std::convert::Infallible;

    fn kind<K: Kept>(&mut self) -> Result<(), Self::Error> {
        if let Some(Rows::Changed(written)) = self.touched.of::<K>() {
            self.rows += written.len() as u64;
        }
        Ok(())
    }
}

fn touched_rows(touched: &Touched) -> u64 {
    let mut counting = Counting { touched, rows: 0 };
    let Ok(()) = each_kept(&mut counting);
    counting.rows
}

/// Whether two notes of what was touched are the same for every kind kept
/// row by row.
struct Alike<'a> {
    one: &'a Touched,
    two: &'a Touched,
    alike: bool,
}

impl EachKept for Alike<'_> {
    type Error = std::convert::Infallible;

    fn kind<K: Kept>(&mut self) -> Result<(), Self::Error> {
        self.alike &= self.one.of::<K>() == self.two.of::<K>();
        Ok(())
    }
}

fn alike(one: &Touched, two: &Touched) -> bool {
    let mut alike = Alike {
        one,
        two,
        alike: true,
    };
    let Ok(()) = each_kept(&mut alike);
    alike.alike
}

fn read(keeper: &Keeper) -> (KeptAt, State) {
    match keeper.read_in_key_order() {
        Ok(Some(read)) => read,
        Ok(None) => panic!("the store holds nothing"),
        Err(unread) => panic!("the store is not read: {unread}"),
    }
}

/// Writes drawn from each seed, taken after every write and laid over one
/// another in runs of every length, are what one take over each run notes.
#[test]
fn touched_laid_over_one_another_is_what_one_take_notes() {
    for seed in 1..=40 {
        let mut seeded = Seeded(seed);
        let mut each = start();
        let mut once = start();
        let _ = (each.take_touched(), once.take_touched());
        for _ in 0..30 {
            let writes = seeded.below(12);
            let mut same = seeded.clone();
            let mut laid = Touched::default();
            for _ in 0..writes {
                write(&mut each, &mut seeded);
                laid.then(each.take_touched());
            }
            for _ in 0..writes {
                write(&mut once, &mut same);
            }
            let taken = once.take_touched();
            assert!(
                alike(&laid, &taken),
                "seed {seed}: laid over {laid:?}, taken once {taken:?}"
            );
            assert!(differing(&each, &once).is_empty());
        }
    }
}

fn changed<K: Kept>(touched: &Touched) -> BTreeMap<K::Key, Noted<K::Row>> {
    match touched.of::<K>() {
        Some(Rows::Changed(changed)) => changed.clone(),
        Some(Rows::Whole) => panic!("taken in whole"),
        None => BTreeMap::new(),
    }
}

fn placed(at: u64, issuer: &str, credential: u8) -> Placed<proto::AcmeAccount> {
    Placed {
        at,
        row: account(issuer, "d", credential),
    }
}

/// Each way two notes meet, kind by kind and key by key.
#[test]
fn touched_laid_over_keeps_the_first_before_and_the_last_after() {
    let notes = |writes: &[&dyn Fn(&mut State)]| -> Vec<Touched> {
        let mut state = start();
        let Ok(_) = state.put::<Accounts>(account("held", "d", 0));
        let _ = state.take_touched();
        writes
            .iter()
            .map(|write| {
                write(&mut state);
                state.take_touched()
            })
            .collect()
    };
    let laid_over = |writes: &[&dyn Fn(&mut State)]| -> Touched {
        let mut laid = Touched::default();
        for touched in notes(writes) {
            laid.then(touched);
        }
        laid
    };
    let note = |write: &dyn Fn(&mut State)| -> Touched { notes(&[write]).pop().expect("a note") };
    let mut laid = Touched::default();
    laid.then(Touched::default());
    assert!(laid.is_empty(), "nothing over nothing");

    let mut laid = Touched::default();
    laid.then(note(&|state| {
        let Ok(_) = state.put::<Accounts>(account("a", "d", 1));
    }));
    assert_eq!(
        changed::<Accounts>(&laid),
        BTreeMap::from([(
            String::from("a"),
            Noted {
                before: None,
                after: Some(placed(1, "a", 1)),
            }
        )]),
        "something over nothing"
    );
    laid.then(Touched::default());
    assert_eq!(
        changed::<Accounts>(&laid).len(),
        1,
        "nothing over something"
    );

    laid.then(note(&|state| {
        let Ok(_) = state.put::<Accounts>(account("b", "d", 2));
    }));
    assert_eq!(
        changed::<Accounts>(&laid).keys().collect::<Vec<_>>(),
        ["a", "b"],
        "keys of both"
    );

    let laid = laid_over(&[
        &|state: &mut State| {
            let Ok(_) = state.put::<Accounts>(account("held", "d", 1));
        },
        &|state: &mut State| {
            let Ok(_) = state.put::<Accounts>(account("held", "d", 2));
        },
    ]);
    assert_eq!(
        changed::<Accounts>(&laid),
        BTreeMap::from([(
            String::from("held"),
            Noted {
                before: Some(placed(0, "held", 0)),
                after: Some(placed(0, "held", 2)),
            }
        )]),
        "the first before, the last after"
    );

    let laid = laid_over(&[
        &|state: &mut State| {
            let Ok(_) = state.put::<Accounts>(account("held", "d", 1));
        },
        &|state: &mut State| {
            state.delete::<Accounts>(&String::from("held"));
        },
    ]);
    assert_eq!(
        changed::<Accounts>(&laid)[&String::from("held")],
        Noted {
            before: Some(placed(0, "held", 0)),
            after: None,
        },
        "a row put then taken out"
    );

    let laid = laid_over(&[
        &|state: &mut State| {
            let Ok(_) = state.put::<Accounts>(account("held", "d", 1));
        },
        &|state: &mut State| {
            let Ok(_) = state.put::<Accounts>(account("held", "d", 0));
        },
    ]);
    assert!(laid.is_empty(), "a row back to what it was: {laid:?}");
    assert!(laid.of::<Accounts>().is_none());

    let laid = laid_over(&[
        &|state: &mut State| {
            let Ok(_) = state.put::<Accounts>(account("new", "d", 1));
        },
        &|state: &mut State| {
            state.delete::<Accounts>(&String::from("new"));
        },
    ]);
    assert!(laid.is_empty(), "a row made and taken out: {laid:?}");

    let laid = laid_over(&[
        &|state: &mut State| {
            state.delete::<Accounts>(&String::from("held"));
        },
        &|state: &mut State| {
            let Ok(_) = state.put::<Accounts>(account("held", "d", 0));
        },
    ]);
    assert_eq!(
        changed::<Accounts>(&laid)[&String::from("held")],
        Noted {
            before: Some(placed(0, "held", 0)),
            after: Some(placed(1, "held", 0)),
        },
        "a row taken out and put back goes last, so it stays noted"
    );

    let whole = || {
        State::decode(&start().encode())
            .expect("reads")
            .take_touched()
    };
    let mut laid = whole();
    laid.then(note(&|state| {
        let Ok(_) = state.put::<Accounts>(account("a", "d", 1));
    }));
    assert_eq!(
        laid.of::<Accounts>(),
        Some(&Rows::Whole),
        "something over whole"
    );
    let mut laid = note(&|state| {
        let Ok(_) = state.put::<Accounts>(account("a", "d", 1));
    });
    laid.then(whole());
    assert_eq!(
        laid.of::<Accounts>(),
        Some(&Rows::Whole),
        "whole over something"
    );
    let mut laid = Touched::default();
    laid.then(whole());
    assert_eq!(
        laid.of::<Accounts>(),
        Some(&Rows::Whole),
        "whole over nothing"
    );
    let mut laid = whole();
    laid.then(Touched::default());
    assert_eq!(
        laid.of::<Accounts>(),
        Some(&Rows::Whole),
        "nothing over whole"
    );

    let laid = laid_over(&[
        &|state: &mut State| {
            let Ok(_) = state.put::<Accounts>(account("a", "d", 1));
        },
        &|state: &mut State| {
            let _ = state.put::<Clashing>(account("c", "e", 1));
        },
    ]);
    assert_eq!(laid.kinds().collect::<Vec<_>>(), ["accounts", "clashing"]);
}

/// A keep after any run of writes leaves a store that reads back as the
/// state, row for row (each row compared decoded, by key), and opens again
/// as it; it writes the rows the run touched and no other, and the rest
/// whole.
#[test]
fn every_keep_reads_back_as_the_state_and_writes_what_was_touched() {
    for seed in 1..=12 {
        let dir = tempfile::tempdir().expect("a directory");
        let place = dir.path().join("state");
        let mut keeper = Keeper::open(&place).expect("a store");
        assert!(
            keeper.read_in_key_order().expect("reads").is_none(),
            "an empty store"
        );
        assert_eq!(keeper.position().expect("reads"), None);
        let mut seeded = Seeded(seed);
        let mut state = start();
        let mut pending = state.take_touched();
        for index in 1..=60 {
            for _ in 0..seeded.below(6) {
                write(&mut state, &mut seeded);
                pending.then(state.take_touched());
            }
            let touched = std::mem::take(&mut pending);
            let wrote = keeper.keep(&at(index), &touched, &state).expect("kept");
            let rows = touched_rows(&touched);
            if index > 1 {
                assert_eq!(wrote.put + wrote.removed, rows, "seed {seed}, keep {index}");
            }
            assert_eq!(
                wrote.rest,
                state.encode_but(&super::super::keeper::apart()).len() as u64
            );
            let (kept_at, kept) = read(&keeper);
            assert_eq!(kept_at, at(index));
            assert_eq!(keeper.position().expect("reads"), Some(at(index)));
            assert!(
                differing(&kept, &state).is_empty(),
                "seed {seed}, keep {index}: {:?}",
                differing(&kept, &state)
            );
            assert_eq!(*kept.derived(), state.test_tables(&super::ONLY).derived());
            if index % 20 == 0 {
                drop(keeper);
                keeper = Keeper::open(&place).expect("opens again");
                let (kept_at, kept) = read(&keeper);
                assert_eq!(kept_at, at(index));
                assert!(
                    differing(&kept, &state).is_empty(),
                    "seed {seed}, opened again"
                );
            }
        }
    }
}

/// A store holding nothing, and a state with one row of the test list to
/// set, not yet kept.
fn spread_start(place: &Path) -> (Keeper, State) {
    let keeper = Keeper::open(place).expect("a store");
    let mut state = start();
    append(&mut state, "first");
    (keeper, state)
}

/// Keeps from position `from` on, `keeps` of them, each of 384 KiB of rows
/// that do not compress spread over three kinds, about a third each: no
/// kind's memtable reaches what makes fjall flush it before the journal
/// passes [`JOURNAL`]. The last position kept.
fn spread(
    keeper: &mut Keeper,
    state: &mut State,
    seeded: &mut Seeded,
    from: u64,
    keeps: u64,
) -> u64 {
    let mut pending = state.take_touched();
    for index in from..from + keeps {
        let padding: String = (0..128 << 10)
            .map(|_| char::from(b'a' + u8::try_from(seeded.below(26)).expect("a letter")))
            .collect();
        let issuer = format!("i{}", index % 4);
        let directory = format!("{index}-{padding}");
        let Ok(_) = state.put::<Accounts>(account(&issuer, &directory, 1));
        let _ = state.put::<Clashing>(account(&issuer, &directory, 2));
        set(state, 0, &directory);
        pending.then(state.take_touched());
        let touched = std::mem::take(&mut pending);
        keeper.keep(&at(index), &touched, state).expect("kept");
    }
    from + keeps - 1
}

/// The journal files of the store at `place`: how many and their bytes.
fn journals(place: &Path) -> (usize, u64) {
    std::fs::read_dir(place)
        .expect("the store's files")
        .map(|entry| entry.expect("a file").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "jnl"))
        .fold((0, 0), |(count, bytes), path| {
            (
                count + 1,
                bytes + std::fs::metadata(path).expect("its size").len(),
            )
        })
}

/// Keeps small writes of one kind, Clashing, from position `from` on, a
/// tenth of a second apart,
/// until the store at `place` holds one journal file of at most
/// [`JOURNAL`], or 30 seconds pass. The last position kept and the journal
/// files then.
fn keep_until_one_journal(
    keeper: &mut Keeper,
    state: &mut State,
    place: &Path,
    from: u64,
) -> (u64, (usize, u64)) {
    let mut index = from;
    for _ in 0..300 {
        let held = journals(place);
        if held.0 == 1 && held.1 <= JOURNAL {
            return (index - 1, held);
        }
        let _ = state.put::<Clashing>(account("small", &format!("small-{index}"), 3));
        let touched = state.take_touched();
        keeper.keep(&at(index), &touched, state).expect("kept");
        index += 1;
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    (index - 1, journals(place))
}

/// The store at `place`, opened again, reads back as `state` at `last`.
fn reads_back(keeper: Keeper, place: &Path, state: &State, last: u64) {
    drop(keeper);
    let keeper = Keeper::open(place).expect("opens again");
    let (kept_at, kept) = read(&keeper);
    assert_eq!(kept_at, at(last));
    assert!(
        differing(&kept, state).is_empty(),
        "{:?}",
        differing(&kept, state)
    );
}

/// Keeps whose rows are spread over kinds so that no kind's memtable ever
/// reaches what makes fjall flush it leave the journal bounded all the
/// same: past [`JOURNAL`] every kind is flushed and the journal let go of.
#[test]
fn a_journal_spread_over_every_kind_is_let_go_of() {
    let dir = tempfile::tempdir().expect("a directory");
    let place = dir.path().join("state");
    let (mut keeper, mut state) = spread_start(&place);
    let keeps = 400;
    let last = spread(&mut keeper, &mut state, &mut Seeded(7), 1, keeps);
    let written = keeps * 3 * (128 << 10);
    assert!(
        written > 2 * JOURNAL,
        "the keeps write past twice the bound"
    );
    let mut held = journals(&place);
    for _ in 0..300 {
        if held.1 <= 2 * JOURNAL {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        held = journals(&place);
    }
    assert!(
        held.1 <= 2 * JOURNAL,
        "{} bytes of journal after {written} bytes of keeps",
        held.1
    );
    reads_back(keeper, &place, &state, last);
}

/// A kind left out of the flushes, as one empty then and written before
/// fjall seals the journal, holds the sealed journal until it is flushed:
/// a later keep flushes it and the journal is let go of. fjall's own bound
/// is set past reach, so that only the keep's bound can let it go.
#[test]
fn a_journal_sealed_with_a_kind_flushed_late_is_let_go_of_by_a_later_keep() {
    super::super::keeper::FJALL_JOURNAL.set(1 << 40);
    let dir = tempfile::tempdir().expect("a directory");
    let place = dir.path().join("state");
    let (mut keeper, mut state) = spread_start(&place);
    keeper.flushing_late(<Accounts as crate::state::Field>::FIELD);
    let spread_to = spread(&mut keeper, &mut state, &mut Seeded(11), 1, 200);
    const {
        assert!(
            200 * 3 * (128 << 10) > JOURNAL,
            "the keeps write past the bound"
        )
    };
    let (last, held) = keep_until_one_journal(&mut keeper, &mut state, &place, spread_to + 1);
    super::super::keeper::FJALL_JOURNAL.set(JOURNAL);
    assert!(
        held.0 == 1 && held.1 <= JOURNAL,
        "{} journal files of {} bytes after the kind flushed late",
        held.0,
        held.1
    );
    reads_back(keeper, &place, &state, last);
}

/// A kind whose rows were put and all taken out, flushed and then compacted
/// away to no table, holds no table as late as its writes in the sealed
/// journal, and nothing in memory: a later keep gives it one and the journal
/// is let go of. Another kind is flushed late, so that the journal is still
/// held when the first kind's tables go; fjall's own bound is set past
/// reach, so that only the keep's bound can let the journal go.
#[test]
fn a_journal_sealed_with_a_kind_compacted_away_is_let_go_of_by_a_later_keep() {
    super::super::keeper::FJALL_JOURNAL.set(1 << 40);
    let dir = tempfile::tempdir().expect("a directory");
    let place = dir.path().join("state");
    let (mut keeper, mut state) = spread_start(&place);
    let issuers = ["a", "b", "c"];
    for issuer in issuers {
        let Ok(_) = state.put::<Accounts>(account(issuer, issuer, 1));
    }
    let touched = state.take_touched();
    keeper.keep(&at(1), &touched, &state).expect("kept");
    for issuer in issuers {
        state.delete::<Accounts>(&issuer.to_string());
    }
    let touched = state.take_touched();
    keeper.keep(&at(2), &touched, &state).expect("kept");
    keeper.flushing_late(<Clashing as crate::state::Field>::FIELD);
    let mut seeded = Seeded(17);
    let mut index = 3;
    while journals(&place).0 == 1 {
        assert!(index < 400, "the journal is sealed");
        let padding: String = (0..128 << 10)
            .map(|_| char::from(b'a' + u8::try_from(seeded.below(26)).expect("a letter")))
            .collect();
        let directory = format!("{index}-{padding}");
        let _ = state.put::<Clashing>(account(&format!("i{}", index % 4), &directory, 2));
        set(&mut state, 0, &directory);
        let touched = state.take_touched();
        keeper.keep(&at(index), &touched, &state).expect("kept");
        index += 1;
    }
    let accounts = <Accounts as crate::state::Field>::FIELD;
    for _ in 0..300 {
        if keeper.tables(accounts) > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        keeper.tables(accounts) > 0,
        "the accounts taken out are flushed"
    );
    keeper.compact(accounts).expect("compacted");
    assert_eq!(
        keeper.tables(accounts),
        0,
        "the accounts' tables are compacted away"
    );
    let (last, held) = keep_until_one_journal(&mut keeper, &mut state, &place, index);
    super::super::keeper::FJALL_JOURNAL.set(JOURNAL);
    assert!(
        held.0 == 1 && held.1 <= JOURNAL,
        "{} journal files of {} bytes after a kind compacted away",
        held.0,
        held.1
    );
    reads_back(keeper, &place, &state, last);
}

/// Keeps a small row of Accounts at position 1, then rows of Clashing and
/// rests of 128 KiB that do not compress until the journal is sealed: the sealed
/// journal holds the accounts' write, which fjall's own flushes never reach.
/// The next position to keep.
fn sealed_over_accounts(keeper: &mut Keeper, state: &mut State, place: &Path, seed: u64) -> u64 {
    let Ok(_) = state.put::<Accounts>(account("held", "held", 1));
    let touched = state.take_touched();
    keeper.keep(&at(1), &touched, state).expect("kept");
    let mut seeded = Seeded(seed);
    let mut index = 2;
    while journals(place).0 == 1 {
        assert!(index < 400, "the journal is sealed");
        let padding: String = (0..128 << 10)
            .map(|_| char::from(b'a' + u8::try_from(seeded.below(26)).expect("a letter")))
            .collect();
        let directory = format!("{index}-{padding}");
        let _ = state.put::<Clashing>(account(&format!("i{}", index % 4), &directory, 2));
        set(state, 0, &directory);
        let touched = state.take_touched();
        keeper.keep(&at(index), &touched, state).expect("kept");
        index += 1;
    }
    index
}

/// While a sealed journal stays held, the keeps mark and flush every
/// keyspace at most once in [`HELD_AGAIN`], however many keeps there are,
/// and a row kept under the mark's own key is put back as it is.
#[test]
fn a_journal_held_for_long_is_marked_at_most_once_in_the_limit_and_the_mark_changes_no_row() {
    use super::super::keeper::HELD_AGAIN;
    super::super::keeper::FJALL_JOURNAL.set(1 << 40);
    let dir = tempfile::tempdir().expect("a directory");
    let place = dir.path().join("state");
    let (mut keeper, mut state) = spread_start(&place);
    let accounts = <Accounts as crate::state::Field>::FIELD;
    let clashing = <Clashing as crate::state::Field>::FIELD;
    keeper.holding_apart(Some(accounts));
    let mut index = sealed_over_accounts(&mut keeper, &mut state, &place, 19);
    keeper
        .write_raw(clashing, Keeper::MARK, Some(b"kept as it is"))
        .expect("written");
    let before = keeper.marked();
    let started = std::time::Instant::now();
    let mut keeps = 0_u32;
    while started.elapsed() < HELD_AGAIN * 5 / 2 {
        let _ = state.put::<Clashing>(account("small", &format!("small-{index}"), 3));
        let touched = state.take_touched();
        keeper.keep(&at(index), &touched, &state).expect("kept");
        index += 1;
        keeps += 1;
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let elapsed = started.elapsed();
    let rounds = keeper.marked() - before;
    assert!(journals(&place).0 > 1, "the journal is still held");
    let bound = 1 + u32::try_from(elapsed.as_millis() / HELD_AGAIN.as_millis()).expect("small");
    assert!(
        (1..=bound).contains(&rounds),
        "{rounds} rounds of marks in {elapsed:?} of {keeps} keeps, at most {bound}"
    );
    assert!(keeps > 5 * rounds, "{keeps} keeps for {rounds} rounds");
    assert_eq!(
        keeper.raw(clashing, Keeper::MARK).expect("read").as_deref(),
        Some(&b"kept as it is"[..]),
        "the row under the mark's key is put back as it is"
    );
    assert_eq!(
        keeper
            .raw(super::super::keeper::META, Keeper::MARK)
            .expect("read"),
        None,
        "where no row is kept under the mark's key, none is"
    );
    keeper
        .write_raw(clashing, Keeper::MARK, None)
        .expect("taken out");
    keeper.holding_apart(None);
    let (last, held) = keep_until_one_journal(&mut keeper, &mut state, &place, index);
    super::super::keeper::FJALL_JOURNAL.set(JOURNAL);
    assert!(
        held.0 == 1 && held.1 <= JOURNAL,
        "{} journal files of {} bytes after the kind held apart is let go",
        held.0,
        held.1
    );
    reads_back(keeper, &place, &state, last);
}

/// A keyspace no keep of this build writes, as a later build's left empty
/// after a roll back, written in a journal and then sealed with it, holds
/// the sealed journal until it is flushed: a later keep marks and flushes
/// it as well, the journal is let go of, and the keyspace stays empty, so
/// that the store still opens.
#[test]
fn a_journal_sealed_with_an_empty_keyspace_of_a_later_build_is_let_go_of() {
    super::super::keeper::FJALL_JOURNAL.set(1 << 40);
    let dir = tempfile::tempdir().expect("a directory");
    let place = dir.path().join("state");
    let (mut keeper, mut state) = spread_start(&place);
    keeper
        .write_raw("later", b"k", Some(b"v"))
        .expect("written");
    keeper.write_raw("later", b"k", None).expect("taken out");
    let index = sealed_over_accounts(&mut keeper, &mut state, &place, 23);
    let (last, held) = keep_until_one_journal(&mut keeper, &mut state, &place, index);
    super::super::keeper::FJALL_JOURNAL.set(JOURNAL);
    assert!(
        held.0 == 1 && held.1 <= JOURNAL,
        "{} journal files of {} bytes after an empty keyspace of a later build",
        held.0,
        held.1
    );
    assert_eq!(keeper.raw("later", b"k").expect("read"), None);
    reads_back(keeper, &place, &state, last);
}

/// A keep whose flushes fail is kept all the same, and a later keep flushes
/// every kind and lets the journal go.
#[test]
fn a_keep_after_flushes_that_failed_lets_the_journal_go() {
    let dir = tempfile::tempdir().expect("a directory");
    let place = dir.path().join("state");
    let (mut keeper, mut state) = spread_start(&place);
    keeper.failing_flushes();
    let spread_to = spread(&mut keeper, &mut state, &mut Seeded(13), 1, 200);
    let (last, held) = keep_until_one_journal(&mut keeper, &mut state, &place, spread_to + 1);
    assert!(
        held.0 == 1 && held.1 <= JOURNAL,
        "{} journal files of {} bytes after flushes that failed",
        held.0,
        held.1
    );
    reads_back(keeper, &place, &state, last);
}

/// A keep that fails before its write leaves the store where the keep
/// before left it: the position and the rows of one keep, never the
/// position of one and the rows of another.
#[test]
fn a_keep_cut_off_before_its_write_leaves_the_keep_before() {
    let dir = tempfile::tempdir().expect("a directory");
    let place = dir.path().join("state");
    let mut keeper = Keeper::open(&place).expect("a store");
    let mut state = start();
    let Ok(_) = state.put::<Accounts>(account("a", "d", 1));
    append(&mut state, "x");
    let touched = state.take_touched();
    keeper.keep(&at(1), &touched, &state).expect("kept");
    let before = state.clone();
    let Ok(_) = state.put::<Accounts>(account("a", "d", 2));
    let Ok(_) = state.put::<Accounts>(account("b", "d", 3));
    set(&mut state, 0, "y");
    let touched = state.take_touched();
    keeper.failing();
    assert!(keeper.keep(&at(2), &touched, &state).is_err());
    drop(keeper);
    let keeper = Keeper::open(&place).expect("opens again");
    let (kept_at, kept) = read(&keeper);
    assert_eq!(kept_at, at(1), "the position before");
    assert!(
        differing(&kept, &before).is_empty(),
        "{:?}",
        differing(&kept, &before)
    );
}

/// A state taken in whole writes every row of every kind kept row by row,
/// and takes out what the store has beyond them.
#[test]
fn a_state_taken_in_whole_replaces_every_row_kept() {
    let dir = tempfile::tempdir().expect("a directory");
    let mut keeper = Keeper::open(&dir.path().join("state")).expect("a store");
    let mut state = start();
    for issuer in ["a", "b", "c"] {
        let Ok(_) = state.put::<Accounts>(account(issuer, "d", 1));
    }
    let touched = state.take_touched();
    keeper.keep(&at(1), &touched, &state).expect("kept");
    let mut other = start();
    for issuer in ["b", "e"] {
        let Ok(_) = other.put::<Accounts>(account(issuer, "d", 7));
    }
    let mut other = State::decode(&other.encode()).expect("reads");
    let touched = other.take_touched();
    assert_eq!(touched.of::<Accounts>(), Some(&Rows::Whole));
    let wrote = keeper.keep(&at(2), &touched, &other).expect("kept");
    assert_eq!(
        (wrote.put, wrote.removed),
        (2, 2),
        "b and e put, a and c taken out"
    );
    let (_, kept) = read(&keeper);
    assert!(
        differing(&kept, &other).is_empty(),
        "{:?}",
        differing(&kept, &other)
    );
}

/// A keep writes into the keyspace of each kind and nowhere else.
#[test]
fn each_kinds_rows_are_kept_under_its_own_name() {
    let dir = tempfile::tempdir().expect("a directory");
    let place = dir.path().join("state");
    let mut keeper = Keeper::open(&place).expect("a store");
    let mut state = start();
    let Ok(_) = state.put::<Accounts>(account("a", "d", 1));
    assert!(state.put::<Clashing>(account("c", "e", 2)).is_ok());
    append(&mut state, "x");
    let touched = state.take_touched();
    keeper.keep(&at(1), &touched, &state).expect("kept");
    assert_eq!(keeper.names(), names_with(META));
    drop(keeper);
    let database = Database::builder(&place).open().expect("opens");
    let held = |name: &str| -> Vec<(Vec<u8>, Vec<u8>)> {
        let keyspace = database
            .keyspace(name, KeyspaceCreateOptions::default)
            .expect("a keyspace");
        keyspace
            .iter()
            .map(|kept| {
                let (key, value) = kept.into_inner().expect("reads");
                (key.to_vec(), value.to_vec())
            })
            .collect()
    };
    assert_eq!(
        held("accounts"),
        [(key_bytes(&String::from("a")), record(&account("a", "d", 1)))]
    );
    assert_eq!(
        held("clashing"),
        [(key_bytes(&String::from("c")), record(&account("c", "e", 2)))]
    );
    let segment = state
        .holding::<Numbered>()
        .keyed()
        .next()
        .expect("a row")
        .1
        .clone();
    assert_eq!(held("numbered"), [(key_bytes(&0u64), record(&segment))]);
    let meta = held(META);
    assert_eq!(
        meta.iter()
            .map(|(key, _)| key.as_slice())
            .collect::<Vec<_>>(),
        [b"position".as_slice(), b"rest".as_slice()]
    );
    assert_eq!(meta[0].1[0], POSITION_FORM);
    assert_eq!(meta[1].1[0], REST_FORM);
    assert_eq!(
        serde_json::from_slice::<KeptAt>(&meta[0].1[1..]).expect("JSON"),
        at(1)
    );
    assert_eq!(
        meta[1].1[1..],
        state.encode_but(&super::super::keeper::apart())
    );
}

/// The names and first bytes of the store are its format: a test names
/// each, so that none changes unseen.
#[test]
fn the_stores_names_and_forms_are_the_format() {
    assert_eq!(META, "#meta");
    assert_eq!(POSITION_FORM, 1);
    assert_eq!(REST_FORM, 1);
    assert_eq!(
        KEPT,
        [
            "members",
            "machines",
            "networks",
            "disks",
            "points",
            "ranges",
            "ports",
            "gateways",
            "hosts",
            "zones",
            "certificates",
            "own_names",
            "stores",
            "keys",
            "challenges",
            "accounts",
            "volumes",
            "layers",
            "taken",
            "regions",
            "sessions",
            "people",
            "attempts",
            "pairings",
            "making",
            "images",
            "listeners",
            "control_builds",
            "reported",
            "carried",
            "point_on",
            "credentials",
            "pools",
            "pool_sizes",
            "called_off",
            "asked_on",
            "control_applies",
            "members_taken",
            "counted",
            "networks_taken",
            "ports_taken",
            "gateways_taken",
            "machines_taken",
            "hosts_taken",
            "zones_taken",
            "certificates_taken",
            "stores_taken",
            "keys_taken",
            "credentials_taken",
            "points_taken",
            "disks_taken"
        ]
    );
    let dir = tempfile::tempdir().expect("a directory");
    let keeper = Keeper::open(&dir.path().join("state")).expect("a store");
    assert_eq!(keeper.names(), names_with("#meta"));
}

/// Every keyspace a store of this build has, `meta` first: the name of each
/// kind kept row by row, test kinds too, in the order of their names.
fn names_with(meta: &str) -> Vec<&str> {
    let mut names = vec![
        "accounts",
        "asked_on",
        "attempts",
        "called_off",
        "carried",
        "certificates",
        "certificates_taken",
        "challenges",
        "clashing",
        "control_applies",
        "control_builds",
        "counted",
        "credentials",
        "credentials_taken",
        "disks",
        "disks_taken",
        "gateways",
        "gateways_taken",
        "hosts",
        "hosts_taken",
        "images",
        "keys",
        "keys_taken",
        "layers",
        "listeners",
        "machines",
        "machines_taken",
        "making",
        "members",
        "members_taken",
        "networks",
        "networks_taken",
        "numbered",
        "own_names",
        "pairings",
        "people",
        "point_on",
        "points",
        "points_taken",
        "pool_sizes",
        "pools",
        "ports",
        "ports_taken",
        "ranges",
        "regions",
        "reported",
        "segments",
        "sessions",
        "stores",
        "stores_taken",
        "taken",
        "volumes",
        "zones",
        "zones_taken",
    ];
    names.sort_unstable();
    names.insert(0, meta);
    names
}

/// A store with something written in it that no keep writes.
fn spoiled(spoil: impl FnOnce(&Database)) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("a directory");
    let place = dir.path().join("state");
    let mut keeper = Keeper::open(&place).expect("a store");
    let mut state = start();
    let Ok(_) = state.put::<Accounts>(account("a", "d", 1));
    append(&mut state, "x");
    append(&mut state, "y");
    let touched = state.take_touched();
    keeper.keep(&at(1), &touched, &state).expect("kept");
    drop(keeper);
    let database = Database::builder(&place).open().expect("opens");
    spoil(&database);
    database
        .persist(fjall::PersistMode::SyncAll)
        .expect("persisted");
    drop(database);
    (dir, place)
}

fn put(database: &Database, name: &str, key: &[u8], value: &[u8]) {
    database
        .keyspace(name, KeyspaceCreateOptions::default)
        .expect("a keyspace")
        .insert(key, value)
        .expect("written");
}

fn remove(database: &Database, name: &str, key: &[u8]) {
    database
        .keyspace(name, KeyspaceCreateOptions::default)
        .expect("a keyspace")
        .remove(key)
        .expect("removed");
}

fn refused(place: &Path) -> StoreUnreadable {
    let keeper = Keeper::open(place).expect("opens");
    match keeper.read_in_key_order() {
        Err(unread) => {
            assert!(!unread.to_string().is_empty());
            let said = std::io::Error::from(unread).to_string();
            assert!(said.contains("a person must look at it"), "{said}");
            drop(keeper);
            Keeper::open(place)
                .expect("opens")
                .read_in_key_order()
                .expect_err("refused again")
        }
        Ok(read) => panic!("read: {:?}", read.map(|(at, _)| at)),
    }
}

#[test]
fn a_store_that_holds_what_no_keep_writes_is_refused_in_words() {
    let (_dir, place) = spoiled(|database| put(database, "accounts", &[0x61], b""));
    assert!(matches!(
        refused(&place),
        StoreUnreadable::Key {
            field: "accounts",
            ..
        }
    ));

    let (_dir, place) = spoiled(|database| {
        put(
            database,
            "accounts",
            &key_bytes(&String::from("b")),
            &[0x0A, 0x09, 0x61],
        );
    });
    assert!(matches!(
        refused(&place),
        StoreUnreadable::Record {
            field: "accounts",
            ..
        }
    ));

    let (_dir, place) = spoiled(|database| {
        put(
            database,
            "accounts",
            &key_bytes(&String::from("b")),
            &record(&account("c", "d", 1)),
        );
    });
    assert!(matches!(
        refused(&place),
        StoreUnreadable::Rows {
            field: "accounts",
            error: NotHeld::OtherKey { .. }
        }
    ));

    let (_dir, place) = spoiled(|database| {
        put(
            database,
            "clashing",
            &key_bytes(&String::from("p")),
            &record(&account("p", "z", 1)),
        );
        put(
            database,
            "clashing",
            &key_bytes(&String::from("q")),
            &record(&account("q", "z", 1)),
        );
    });
    assert!(matches!(
        refused(&place),
        StoreUnreadable::Rows {
            field: "clashing",
            error: NotHeld::Unreadable(_)
        }
    ));

    let (_dir, place) = spoiled(|database| remove(database, "numbered", &key_bytes(&0u64)));
    assert!(matches!(
        refused(&place),
        StoreUnreadable::Rows {
            field: "numbered",
            error: NotHeld::Hole { at: 0 }
        }
    ));

    let (_dir, place) = spoiled(|database| put(database, META, b"position", &[2, b'{']));
    assert!(matches!(
        refused(&place),
        StoreUnreadable::Form {
            what: "position",
            form: Some(2)
        }
    ));

    let (_dir, place) = spoiled(|database| put(database, META, b"position", &[]));
    assert!(matches!(
        refused(&place),
        StoreUnreadable::Form {
            what: "position",
            form: None
        }
    ));

    let (_dir, place) = spoiled(|database| put(database, META, b"position", &[1, b'{']));
    assert!(matches!(refused(&place), StoreUnreadable::Position(_)));

    let (_dir, place) = spoiled(|database| put(database, META, b"rest", &[0]));
    assert!(matches!(
        refused(&place),
        StoreUnreadable::Form {
            what: "rest",
            form: Some(0)
        }
    ));

    let (_dir, place) = spoiled(|database| put(database, META, b"rest", &[1, 0xFF]));
    assert!(matches!(refused(&place), StoreUnreadable::Rest(_)));

    let (_dir, place) = spoiled(|database| remove(database, META, b"rest"));
    assert!(matches!(refused(&place), StoreUnreadable::NoRest));

    let (_dir, place) = spoiled(|database| remove(database, META, b"position"));
    assert!(matches!(
        refused(&place),
        StoreUnreadable::NoPosition { .. }
    ));

    let (_dir, place) = spoiled(|database| {
        let mut rest = start();
        let Ok(_) = rest.put::<Accounts>(account("w", "d", 1));
        let mut value = vec![REST_FORM];
        value.extend_from_slice(&rest.encode());
        put(database, META, b"rest", &value);
    });
    assert!(matches!(
        refused(&place),
        StoreUnreadable::WholeAndRows { field: "accounts" }
    ));
}

#[test]
fn a_store_with_rows_of_a_kind_this_build_does_not_keep_is_not_opened() {
    let (_dir, place) = spoiled(|database| {
        database
            .keyspace("later", KeyspaceCreateOptions::default)
            .expect("a keyspace");
    });
    let keeper = Keeper::open(&place).expect("an empty keyspace of a later kind is let be");
    assert!(keeper.read_in_key_order().expect("reads").is_some());
    drop(keeper);
    let (_dir, place) = spoiled(|database| put(database, "later", b"k", b"v"));
    let Err(refused) = Keeper::open(&place) else {
        panic!("opened");
    };
    assert!(refused.to_string().contains("later"), "{refused}");
}

#[test]
fn a_store_with_only_rows_and_no_position_is_refused() {
    let dir = tempfile::tempdir().expect("a directory");
    let place = dir.path().join("state");
    drop(Keeper::open(&place).expect("a store"));
    let database = Database::builder(&place).open().expect("opens");
    put(
        &database,
        "accounts",
        &key_bytes(&String::from("a")),
        &record(&account("a", "d", 1)),
    );
    database
        .persist(fjall::PersistMode::SyncAll)
        .expect("persisted");
    drop(database);
    assert!(matches!(
        refused(&place),
        StoreUnreadable::NoPosition { .. }
    ));
}

/// A node reads a store only from rules 5: below them a state's kinds stand
/// in an order the store does not keep, and a store at rules 4 is refused.
#[test]
fn a_store_below_rules_five_is_refused_to_a_node() {
    let dir = tempfile::tempdir().expect("a directory");
    let mut keeper = Keeper::open(&dir.path().join("state")).expect("a store");
    let mut state = start();
    let Ok(_) = state.put::<Accounts>(account("a", "d", 1));
    let touched = state.take_touched();
    keeper.keep(&at(1), &touched, &state).expect("kept");
    let Err(refused) = keeper.read() else {
        panic!("a rules-4 store is read");
    };
    assert!(
        matches!(refused, StoreUnreadable::BeforeKeyOrder { rules: 4 }),
        "{refused}"
    );
    assert!(refused.to_string().contains("rules 4"), "{refused}");
    assert!(keeper.read_in_key_order().expect("reads").is_some());
}

/// From rules 5 a state read back from the store is the state itself, order
/// included: the state's own equality, which compares each kind's rows in
/// order, says so, also for rows put out of the order of their keys, which
/// stand in key order from rules 5.
#[test]
fn from_rules_five_a_store_reads_back_as_the_state_order_included() {
    let dir = tempfile::tempdir().expect("a directory");
    let mut keeper = Keeper::open(&dir.path().join("state")).expect("a store");
    let mut state = State::from(proto::State {
        rules: 5,
        ..Default::default()
    });
    for issuer in ["a", "b", "c"] {
        let Ok(_) = state.put::<Accounts>(account(issuer, "d", 1));
    }
    let touched = state.take_touched();
    keeper.keep(&at(1), &touched, &state).expect("kept");
    let (kept_at, kept) = read(&keeper);
    assert_eq!(kept_at, at(1));
    let Some((_, by_node)) = keeper.read().expect("reads") else {
        panic!("the store holds nothing");
    };
    assert!(by_node == state, "{:?}", by_node.differing_tables(&state));
    assert!(kept == state);

    let mut other = State::from(proto::State {
        rules: 5,
        ..Default::default()
    });
    for issuer in ["c", "a", "b"] {
        let Ok(_) = other.put::<Accounts>(account(issuer, "d", 1));
    }
    let touched = other.take_touched();
    keeper.keep(&at(2), &touched, &other).expect("kept");
    let Some((_, by_node)) = keeper.read().expect("reads") else {
        panic!("the store holds nothing");
    };
    assert!(
        by_node == other,
        "rows put out of key order stand in key order from rules 5, as read back: {:?}",
        by_node.differing_tables(&other)
    );
    assert!(differing(&by_node, &other).is_empty(), "the same rows");
}

/// Every file under `dir` with where `needle` stands in it.
fn holding(dir: &Path, needle: &[u8]) -> Vec<(std::path::PathBuf, usize)> {
    let mut found = Vec::new();
    let mut left = vec![dir.to_path_buf()];
    while let Some(at) = left.pop() {
        for entry in std::fs::read_dir(&at).expect("a directory") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                left.push(path);
                continue;
            }
            let bytes = std::fs::read(&path).expect("a file");
            if let Some(offset) = bytes
                .windows(needle.len())
                .position(|window| window == needle)
            {
                found.push((path, offset));
            }
        }
    }
    found.sort();
    found
}

/// What a store spoiled under the keeper reads as: refused, or an older
/// keep whole; never the position `at` with rows other than `state`'s.
fn never_wrong(place: &Path, at: &KeptAt, state: &State, before: Option<(&KeptAt, &State)>) {
    let Ok(keeper) = Keeper::open(place) else {
        return;
    };
    match keeper.read_in_key_order() {
        Err(_) => {}
        Ok(None) => assert!(before.is_none(), "a store with a keep reads as empty"),
        Ok(Some((kept_at, kept))) if kept_at == *at => {
            assert!(
                differing(&kept, state).is_empty(),
                "read wrong at its own position"
            );
        }
        Ok(Some((kept_at, kept))) => {
            let Some((before_at, before)) = before else {
                panic!("read at {kept_at:?}, a position never kept");
            };
            assert_eq!(kept_at, *before_at);
            assert!(
                differing(&kept, before).is_empty(),
                "the keep before, read wrong"
            );
        }
    }
}

fn marked(credential: u8) -> proto::AcmeAccount {
    account(
        "https://a-marked-issuer.example",
        "https://a-marked-directory.example",
        credential,
    )
}

/// A byte of a kept value flipped on disk, in the journal or in a table
/// file, is caught by the store's own checksums: the store is refused or
/// reads an older keep, never a wrong row.
#[test]
fn a_kept_value_flipped_on_disk_is_never_read_as_a_row() {
    for flushed in [false, true] {
        let dir = tempfile::tempdir().expect("a directory");
        let place = dir.path().join("state");
        let mut keeper = Keeper::open(&place).expect("a store");
        let mut state = start();
        let Ok(_) = state.put::<Accounts>(marked(1));
        let touched = state.take_touched();
        keeper.keep(&at(1), &touched, &state).expect("kept");
        if flushed {
            keeper.flush().expect("flushed");
        }
        drop(keeper);
        let kept = record(&marked(1));
        let found = holding(&place, &kept);
        let spoiled: Vec<_> = found
            .iter()
            .filter(|(path, _)| {
                let journal = path.extension().is_some_and(|extension| extension == "jnl");
                journal != flushed
            })
            .collect();
        assert!(
            !spoiled.is_empty(),
            "the record is in a {} file: {found:?}",
            if flushed { "table" } else { "journal" }
        );
        for (path, offset) in spoiled {
            let mut bytes = std::fs::read(path).expect("a file");
            bytes[offset + kept.len() / 2] ^= 0x01;
            std::fs::write(path, bytes).expect("written");
        }
        never_wrong(&place, &at(1), &state, None);
    }
}

/// The journal cut at the edge of a field of a kept record leaves the keep
/// it was in out whole: the store reads the keep before, or is refused.
#[test]
fn a_kept_value_cut_at_a_fields_edge_is_never_read_as_a_row() {
    let dir = tempfile::tempdir().expect("a directory");
    let place = dir.path().join("state");
    let mut keeper = Keeper::open(&place).expect("a store");
    let mut state = start();
    let Ok(_) = state.put::<Accounts>(account("a", "d", 1));
    let touched = state.take_touched();
    keeper.keep(&at(1), &touched, &state).expect("kept");
    let before = state.clone();
    let Ok(_) = state.put::<Accounts>(marked(2));
    let touched = state.take_touched();
    keeper.keep(&at(2), &touched, &state).expect("kept");
    drop(keeper);
    let kept = record(&marked(2));
    let found = holding(&place, &kept);
    let (journal, offset) = found
        .iter()
        .find(|(path, _)| path.extension().is_some_and(|extension| extension == "jnl"))
        .expect("the record in the journal");
    let edge = offset + kept.len() - 3;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(journal)
        .expect("the journal");
    file.set_len(edge as u64).expect("cut");
    drop(file);
    never_wrong(&place, &at(2), &state, Some((&at(1), &before)));
}

/// What a keep writes is the store's format, kept for good: each keyspace's
/// keys and values as bytes, a key with a 0x00 in its string and a number
/// key among them, each row's record, the position as its JSON and the
/// rest, each value of `#meta` led by its form. A build of serde, prost,
/// openraft or this crate that changes one byte a store holds fails here.
#[test]
fn the_kept_bytes_are_pinned() {
    let dir = tempfile::tempdir().expect("a directory");
    let place = dir.path().join("state");
    let mut keeper = Keeper::open(&place).expect("a store");
    let (position, state, touched) = pinned();
    keeper.keep(&position, &touched, &state).expect("kept");
    drop(keeper);
    let database = Database::builder(&place).open().expect("opens");
    assert_eq!(kept_rows(&database), GOLDEN);
    let position = database
        .keyspace(META, KeyspaceCreateOptions::default)
        .expect("a keyspace")
        .get(b"position")
        .expect("reads")
        .expect("a position");
    assert_eq!(
        std::str::from_utf8(&position[1..]).expect("UTF-8"),
        concat!(
            r#"{"applied":{"leader_id":{"term":2,"node_id":5},"index":9},"#,
            r#""membership":{"log_id":{"leader_id":{"term":2,"node_id":5},"index":3},"#,
            r#""membership":{"configs":[[5]],"nodes":{"5":{"addr":"n5:7000"}}}}}"#,
        )
    );
}

/// The state [`the_kept_bytes_are_pinned`] keeps, its position, and what a
/// keep of it writes: every row.
fn pinned() -> (KeptAt, State, Touched) {
    let mut state = State::from(proto::State {
        rules: 5,
        ..Default::default()
    });
    let Ok(_) = state.put::<Accounts>(account("a\0b", "d", 7));
    append(&mut state, "x");
    let touched = state.take_touched();
    let position = KeptAt {
        applied: at(9).applied,
        membership: StoredMembershipOf::<Types>::new(
            at(3).applied,
            MembershipOf::<Types>::new(
                vec![BTreeSet::from([5])],
                BTreeMap::from([(5, BasicNode::new("n5:7000"))]),
            )
            .expect("a membership"),
        ),
    };
    (position, state, touched)
}

/// Every row of every keyspace of `database`, as keyspace, key and value in
/// hexadecimal, in order.
fn kept_rows(database: &Database) -> Vec<String> {
    let mut kept = Vec::new();
    for name in database.list_keyspace_names() {
        let keyspace = database
            .keyspace(&name, KeyspaceCreateOptions::default)
            .expect("a keyspace");
        for row in keyspace.iter() {
            let (key, value) = row.into_inner().expect("reads");
            kept.push(format!("{} {} {}", &*name, hex(&key), hex(&value)));
        }
    }
    kept.sort();
    kept
}

/// The stores checked in under cluster/tests/kept-golden, each named for the
/// commit whose keeper and fjall wrote it with [`write_a_golden_store`]: its
/// journal and the tables a flush wrote.
fn golden_stores() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/kept-golden")
}

fn copied(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("a directory");
    for entry in std::fs::read_dir(from).expect("a directory to copy") {
        let entry = entry.expect("an entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("a type").is_dir() {
            copied(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copied");
        }
    }
}

#[test]
#[ignore = "writes a golden store into VIRTAX_GOLDEN_OUT; run it at the commit it is named for"]
fn write_a_golden_store() {
    let out = PathBuf::from(
        std::env::var("VIRTAX_GOLDEN_OUT").expect("VIRTAX_GOLDEN_OUT names a directory"),
    );
    let mut keeper = Keeper::open(&out).expect("a store");
    let (position, state, touched) = pinned();
    keeper.keep(&position, &touched, &state).expect("kept");
    keeper.flush().expect("its tables written");
}

/// A store an earlier keeper and fjall wrote opens with this build, reads
/// back as the state it kept, position included, and holds the same bytes:
/// a fjall that can no longer read its files, or reads them otherwise,
/// fails here before a node meets such a store.
#[test]
fn every_golden_store_reads_back_as_it_was_kept() {
    let mut stores: Vec<PathBuf> = std::fs::read_dir(golden_stores())
        .expect("tests/kept-golden is there")
        .map(|entry| entry.expect("an entry").path())
        .filter(|path| path.is_dir())
        .collect();
    stores.sort();
    assert!(!stores.is_empty(), "at least one golden store");
    let (position, state, _) = pinned();
    for golden in stores {
        let dir = tempfile::tempdir().expect("a directory");
        let place = dir.path().join("state");
        copied(&golden, &place);
        let keeper = Keeper::open(&place)
            .unwrap_or_else(|error| panic!("{}: opens: {error}", golden.display()));
        let (kept_at, kept) = keeper
            .read()
            .unwrap_or_else(|error| panic!("{}: reads: {error}", golden.display()))
            .unwrap_or_else(|| panic!("{}: holds a state", golden.display()));
        assert_eq!(kept_at, position, "{}", golden.display());
        assert!(kept == state, "{}: the state kept", golden.display());
        drop(keeper);
        let database = Database::builder(&place).open().expect("opens");
        assert_eq!(kept_rows(&database), GOLDEN, "{}", golden.display());
    }
}

/// The store [`the_kept_bytes_are_pinned`] writes, one line a row:
/// keyspace, key and value, the bytes in hexadecimal.
const GOLDEN: &[&str] = &[
    "#meta 706f736974696f6e 017b226170706c696564223a7b226c65616465725f6964223a7b227465726d223a322c226e6f64655f6964223a357d2c22696e646578223a397d2c226d656d62657273686970223a7b226c6f675f6964223a7b226c65616465725f6964223a7b227465726d223a322c226e6f64655f6964223a357d2c22696e646578223a337d2c226d656d62657273686970223a7b22636f6e66696773223a5b5b355d5d2c226e6f646573223a7b2235223a7b2261646472223a226e353a37303030227d7d7d7d7d",
    "#meta 72657374 01b80205",
    "accounts 6100ff620000 0a036100621201641a0107",
    "numbered 0000000000000000 0a0178",
];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A store received whole takes the place of the one kept: the node reads
/// the received state from the place. A stop after the kept store was moved
/// aside and before the received one was put in is put right at the next
/// start: the kept store is put back, and nothing beside the place is left.
#[test]
fn a_store_received_takes_the_place_of_the_kept_one_and_a_stop_between_is_put_right() {
    let dir = tempfile::tempdir().expect("a directory");
    let place = dir.path().join("state");
    let mut kept = start();
    let Ok(_) = kept.put::<Accounts>(account("a", "d", 1));
    let mut keeper = Keeper::open(&place).expect("a store");
    keeper
        .keep(&at(1), &kept.take_touched(), &kept)
        .expect("kept");
    drop(keeper);

    let received = dir.path().join("state.receiving");
    let mut sent = start();
    let Ok(_) = sent.put::<Accounts>(account("b", "e", 2));
    let mut receiving = Keeper::open(&received).expect("a store received");
    receiving
        .keep(&at(9), &sent.take_touched(), &sent)
        .expect("written");
    drop(receiving);
    let installed = Keeper::installed_from(&place, &received).expect("installed");
    let (position, state) = read(&installed);
    assert_eq!(position, at(9));
    assert!(differing(&state, &sent).is_empty(), "the state received");
    assert!(
        !received.try_exists().expect("looked"),
        "nothing left where it came"
    );
    let old = dir.path().join("state.old");
    assert!(!old.try_exists().expect("looked"), "nothing left beside");
    drop(installed);

    std::fs::rename(&place, &old).expect("the kept store moved aside, as a stop leaves it");
    Keeper::recovered(&place).expect("put right");
    let keeper = Keeper::open(&place).expect("opens");
    let (position, _) = read(&keeper);
    assert_eq!(position, at(9), "the store moved aside is put back");
    assert!(!old.try_exists().expect("looked"));
}

/// Every kind held as a table is kept apart from the rest: as rows of its
/// own, or as the places' runs.
#[test]
fn every_kind_held_as_a_table_is_kept_apart_from_the_rest() {
    let apart: BTreeSet<&str> = super::super::keeper::apart().into_iter().collect();
    let held: BTreeSet<&str> = proto::HELD_FIELDS.iter().copied().collect();
    assert_eq!(
        held.difference(&apart).collect::<Vec<_>>(),
        Vec::<&&str>::new(),
        "kinds held as tables that a keep writes whole with the rest"
    );
    assert_eq!(
        apart.difference(&held).collect::<Vec<_>>(),
        Vec::<&&str>::new(),
        "kinds kept apart that are no table"
    );
}

/// The field numbers of the agreed state a message's bytes hold.
fn fields_in(mut bytes: &[u8]) -> BTreeSet<u32> {
    let mut found = BTreeSet::new();
    while !bytes.is_empty() {
        let (number, wire) = prost::encoding::decode_key(&mut bytes).expect("a key");
        found.insert(number);
        prost::encoding::skip_field(
            wire,
            number,
            &mut bytes,
            prost::encoding::DecodeContext::default(),
        )
        .expect("a field");
    }
    found
}

/// From the fifth rules, a keep of a state with a thing of each ordered kind
/// writes every row it touched as a row, counts them, and writes no field
/// of a kind held as a table in the rest.
#[test]
fn the_rest_a_keep_writes_holds_no_kind_held_as_a_table() {
    use virtax_machine::proto as model;
    let dir = tempfile::tempdir().expect("a directory");
    let mut keeper = Keeper::open(&dir.path().join("state")).expect("a store");
    let mut state = State::from(proto::State {
        rules: 5,
        ..Default::default()
    });
    let _ = state.take_touched();
    let Ok(_) = state.put::<super::super::Machines>(proto::Placed {
        id: String::from("mch_1"),
        ..Default::default()
    });
    let Ok(_) = state.put::<super::super::Points>(model::Point {
        id: String::from("pnt_1"),
        ..Default::default()
    });
    let Ok(_) = state.put::<super::super::Disks>(model::Disk {
        id: String::from("dsk_1"),
        ..Default::default()
    });
    let Ok(_) = state.put::<Accounts>(account("a", "d", 1));
    let touched = state.take_touched();
    let wrote = keeper.keep(&at(1), &touched, &state).expect("kept");
    assert_eq!(
        wrote.put,
        touched_rows(&touched),
        "a keep counts every row it writes: {wrote:?}"
    );
    assert!(
        wrote.put >= 4,
        "the machine, the point, the disk and the account at least: {wrote:?}"
    );
    let held: BTreeMap<u32, &str> = proto::STATE_FIELDS
        .iter()
        .filter(|(name, _)| proto::HELD_FIELDS.contains(name))
        .map(|(name, number)| (*number, *name))
        .collect();
    let rest = state.encode_but(&super::super::keeper::apart());
    let whole: Vec<&str> = fields_in(&rest)
        .into_iter()
        .filter_map(|number| held.get(&number).copied())
        .collect();
    assert_eq!(
        whole,
        Vec::<&str>::new(),
        "kinds held as tables written whole with the rest at every keep"
    );
    let Some((_, kept)) = keeper.read().expect("reads") else {
        panic!("the store holds nothing");
    };
    assert!(kept == state, "{:?}", kept.differing_tables(&state));
}
