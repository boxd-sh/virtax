//! A whole kind taken in at once is what its rows put one at a time make:
//! the same rows, the same entries in every index, the same answer to every
//! question, the same counts derived, and the same refusal in the same words
//! at the same row.

use super::allocations::counted;
use crate::proto;
use crate::state::table::{Clash, Field, Kind, Table, Untaken};
use crate::state::{Counted, Derived, State};

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides.max(1)
    }
}

/// Accounts with three indexes: a label for each of the credentials' bytes
/// (several values a row), the directory's host when it names one (none or
/// one), and the directory itself, unique.
pub(in crate::state) struct Bulk;

impl Field for Bulk {
    const FIELD: &'static str = "bulk";
    type Key = String;
    type Row = proto::AcmeAccount;
}

impl Kind for Bulk {
    type Indexes = BulkIndexes;

    fn key(row: &proto::AcmeAccount) -> String {
        row.issuer.clone()
    }

    fn keyed(row: &proto::AcmeAccount) -> bool {
        !row.issuer.is_empty()
    }
}

crate::index!(pub(in crate::state) ByByte on Bulk: u8 = |row| row.credentials.iter().copied());
crate::index!(pub(in crate::state) ByHost on Bulk: String = |row| row.directory.strip_prefix("https://").map(String::from));
crate::index!(pub(in crate::state) unique ByDirectory on Bulk: String = |row| Some(row.directory.clone()));
crate::indexes!(pub(in crate::state) BulkIndexes for Bulk { ByByte, ByHost; unique ByDirectory });

/// The table of `rows` as it was taken in before: each row put in turn,
/// refused at the first row whose put is.
fn one_at_a_time(rows: Vec<proto::AcmeAccount>) -> Result<Table<Bulk>, Untaken> {
    let mut table = Table::<Bulk>::default();
    for row in rows {
        if !Bulk::keyed(&row) {
            return Err(Untaken::NoKey { field: Bulk::FIELD });
        }
        let key = Bulk::key(&row);
        if table.held(&key).is_some() {
            return Err(Untaken::SameKey {
                field: Bulk::FIELD,
                key: format!("{key:?}"),
            });
        }
        if let Err(clash) = table.put(row) {
            let Clash { index, holder } = clash;
            return Err(Untaken::Clash {
                field: Bulk::FIELD,
                key: format!("{key:?}"),
                index,
                holder: format!("{holder:?}"),
            });
        }
    }
    Ok(table)
}

fn drawn(dice: &mut Dice, rows: u64) -> Vec<proto::AcmeAccount> {
    (0..rows)
        .map(|n| proto::AcmeAccount {
            issuer: match dice.roll(60) {
                0 => String::new(),
                1 | 2 => format!("i{}", dice.roll(n.max(1))),
                _ => format!("i{n}"),
            },
            directory: match dice.roll(4) {
                0 => format!("plain-{n}"),
                1 if dice.roll(8) == 0 => format!("https://d{}.example", dice.roll(n.max(1))),
                _ => format!("https://d{n}.example"),
            },
            credentials: (0..dice.roll(4)).map(|_| dice.roll(6) as u8).collect(),
        })
        .collect()
}

/// Every question an index answers, asked of both tables.
fn answers(table: &Table<Bulk>) -> Vec<String> {
    let mut said = vec![
        format!("{:?}", table.entries::<ByByte>()),
        format!("{:?}", table.entries::<ByHost>()),
        format!("{:?}", table.entries::<ByDirectory>()),
        format!("{:?}", table.in_order().collect::<Vec<_>>()),
    ];
    for byte in 0..6u8 {
        said.push(format!(
            "{byte}: {} {:?} {:?}",
            table.count::<ByByte>(&byte),
            table
                .on::<ByByte>(&byte)
                .map(|row| &row.issuer)
                .collect::<Vec<_>>(),
            table
                .by_in_order::<ByByte>(byte..)
                .map(|row| &row.issuer)
                .collect::<Vec<_>>()
        ));
    }
    let mut cursor = None;
    loop {
        let page: Vec<_> = table.page::<ByHost>(cursor.as_ref()).take(7).collect();
        let Some(last) = page.last() else {
            break;
        };
        said.push(format!(
            "{:?}",
            page.iter().map(|row| row.key).collect::<Vec<_>>()
        ));
        cursor = Some(last.cursor());
    }
    said
}

#[test]
fn a_kind_taken_in_at_once_is_what_its_rows_put_one_at_a_time_make() {
    let mut refused = 0;
    for seed in 1..=400_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let count = dice.roll(80);
        let rows = drawn(&mut dice, count);
        let at_once = Table::<Bulk>::of(rows.clone());
        let in_turn = one_at_a_time(rows);
        match (&at_once, &in_turn) {
            (Ok(at_once), Ok(in_turn)) => {
                assert!(at_once == in_turn, "seed {seed}: the rows");
                assert_eq!(
                    answers(at_once),
                    answers(in_turn),
                    "seed {seed}: the indexes"
                );
            }
            (Err(at_once), Err(in_turn)) => {
                assert_eq!(at_once, in_turn, "seed {seed}: the refusal");
                refused += 1;
            }
            _ => panic!("seed {seed}: {at_once:?} against {in_turn:?}"),
        }
    }
    assert!(
        refused > 40 && refused < 360,
        "the runs refuse some states and take others ({refused} of 400 refused)"
    );
}

#[test]
fn a_refusal_is_said_at_the_row_where_one_at_a_time_says_it() {
    let row = |issuer: &str, directory: &str| proto::AcmeAccount {
        issuer: issuer.into(),
        directory: directory.into(),
        credentials: vec![1],
    };
    let cases = [
        vec![row("a", "x"), row("b", "x"), row("a", "y")],
        vec![row("a", "x"), row("a", "y"), row("b", "x")],
        vec![row("a", "x"), row("", "y"), row("b", "x")],
        vec![row("a", "x"), row("b", "y"), row("c", "y"), row("", "z")],
    ];
    for rows in cases {
        let at_once = Table::<Bulk>::of(rows.clone()).map(|_| ());
        let in_turn = one_at_a_time(rows.clone()).map(|_| ());
        assert_eq!(at_once, in_turn, "{rows:?}");
        assert!(at_once.is_err());
    }
}

#[test]
fn counts_gathered_at_once_are_what_adding_and_taking_one_at_a_time_make() {
    for seed in 1..=200_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x2545_f491_4f6c_dd1d) | 1);
        let mut gathered = Counted::<String>::gathering();
        let mut in_turn = Counted::<String>::default();
        let mut held = Vec::new();
        for _ in 0..dice.roll(300) {
            if !held.is_empty() && dice.roll(3) == 0 {
                let at = dice.roll(held.len() as u64) as usize;
                let value: String = held.swap_remove(at);
                gathered.take(&value);
                in_turn.take(&value);
            } else {
                let value = format!("v{}", dice.roll(12));
                gathered.add(value.clone());
                in_turn.add(value.clone());
                held.push(value);
            }
        }
        assert!(gathered.gathered() == in_turn, "seed {seed}");
    }
}

#[test]
fn what_a_state_taken_in_derives_is_what_its_rows_fed_one_at_a_time_make() {
    let mut state = State::from(proto::State::default());
    let mut dice = Dice(7);
    for n in 0..500u64 {
        let row = proto::AcmeAccount {
            issuer: format!("i{}", dice.roll(120)),
            directory: format!("d{}", dice.roll(9)),
            credentials: vec![n as u8],
        };
        if dice.roll(5) == 0 {
            state.delete::<crate::state::Accounts>(&row.issuer);
        } else {
            let Ok(_) = state.put::<crate::state::Accounts>(row);
        }
    }
    let taken_in = State::decode(&state.encode()).expect("read");
    assert!(*taken_in.derived() == *state.derived());
    assert!(
        *taken_in.derived() != Derived::default(),
        "something is derived"
    );
}

#[test]
fn a_copy_of_a_state_taken_in_at_once_shares_everything() {
    let mut state = State::from(proto::State::default());
    for n in 0..2_000u64 {
        let Ok(_) = state.put::<crate::state::Accounts>(proto::AcmeAccount {
            issuer: format!("i{n}"),
            directory: format!("d{}", n % 13),
            credentials: vec![n as u8],
        });
    }
    let taken_in = State::decode(&state.encode()).expect("read");
    let mut copy = None;
    let made = counted(|| copy = Some(taken_in.clone()));
    assert!(copy.is_some());
    assert_eq!(made, 0, "a copy allocates nothing");
}
