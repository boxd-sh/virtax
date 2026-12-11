use super::{CHUNK, Listed, Listing};
use crate::proto;
use crate::state::Feeds;
use crate::state::kinds::written;
use crate::state::table::Field;
use crate::state::tests::prost_whole;

struct Accounts;

impl Field for Accounts {
    const FIELD: &'static str = "accounts";
    type Key = u64;
    type Row = proto::AcmeAccount;
}

impl Feeds for Accounts {}

impl Listing for Accounts {
    type Beside = ();
}

fn row(n: u64) -> proto::AcmeAccount {
    proto::AcmeAccount {
        issuer: format!("i{n}"),
        directory: format!("https://d{}.example", n % 7),
        credentials: n.to_le_bytes().to_vec(),
    }
}

/// A small generator of its own, so that a run is the same on every machine.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, below: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % below.max(1)
    }
}

fn same(listed: &Listed<Accounts>, model: &[proto::AcmeAccount]) -> bool {
    listed.listed() == model.len() as u64
        && listed.rows().eq(model.iter())
        && (0..)
            .zip(model)
            .all(|(at, row)| listed.get(at) == Some(row))
        && listed.get(model.len() as u64).is_none()
}

#[test]
fn random_appends_writes_and_copies_hold_the_rows_a_plain_list_holds() {
    for seed in 1..=24_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut listed = Listed::<Accounts>::default();
        let mut model: Vec<proto::AcmeAccount> = Vec::new();
        let mut versions: Vec<(Listed<Accounts>, Vec<proto::AcmeAccount>)> = Vec::new();
        for step in 0..600 {
            match dice.roll(10) {
                0..=4 => {
                    let at = listed.push(row(step));
                    assert_eq!(at, model.len() as u64, "a row put last is at the end");
                    model.push(row(step));
                }
                5..=7 if !model.is_empty() => {
                    let at = dice.roll(model.len() as u64);
                    let before = listed.set(at, row(10_000 + step));
                    let index = usize::try_from(at).expect("a position of the model");
                    assert_eq!(
                        before.as_ref(),
                        Some(&model[index]),
                        "a write answers the row it replaced"
                    );
                    model[index] = row(10_000 + step);
                }
                8 => versions.push((listed.clone(), model.clone())),
                _ => {
                    let past = model.len() as u64 + dice.roll(3);
                    assert_eq!(
                        listed.set(past, row(step)),
                        None,
                        "a write past the end changes nothing"
                    );
                }
            }
            assert!(same(&listed, &model), "seed {seed} step {step}");
        }
        for (at, (version, model)) in versions.iter().enumerate() {
            assert!(
                same(version, model),
                "seed {seed}: the copy taken {at}th still holds its rows after every later write"
            );
        }
    }
}

#[test]
fn an_older_copy_read_after_a_newer_one_was_written_gives_its_own_rows() {
    let older: Listed<Accounts> = (0..200).map(row).collect();
    let mut newer = older.clone();
    for at in [0, 63, 64, 130, 199] {
        newer.set(at, row(5_000 + at));
    }
    newer.push(row(9_999));
    let rows: Vec<_> = (0..200).map(row).collect();
    assert!(same(&older, &rows), "the older copy is as it was");
    for at in [0, 63, 64, 130, 199] {
        assert_eq!(newer.get(at), Some(&row(5_000 + at)));
        assert_eq!(older.get(at), Some(&row(at)));
    }
    let mut oldest_written = older.clone();
    oldest_written.set(1, row(7_777));
    assert_eq!(
        newer.get(1),
        Some(&row(1)),
        "a write to the older copy does not reach the newer"
    );
    assert_eq!(older.get(1), Some(&row(1)), "nor the copy it was made from");
}

#[test]
fn a_copy_shares_every_chunk_until_it_writes_one_and_then_that_one_alone() {
    let listed: Listed<Accounts> = (0..(CHUNK as u64 * 5 + 3)).map(row).collect();
    let mut copy = listed.clone();
    assert!(
        (0..listed.listed()).all(|at| listed.shares(&copy, at)),
        "a copy shares every chunk"
    );
    let written = CHUNK as u64 * 2 + 7;
    copy.set(written, row(1));
    for at in 0..listed.listed() {
        let same_chunk = at / CHUNK as u64 == written / CHUNK as u64;
        assert_eq!(
            listed.shares(&copy, at),
            !same_chunk,
            "only the chunk written is copied (position {at})"
        );
    }
    let mut appended = listed.clone();
    appended.push(row(2));
    let last = listed.listed() - 1;
    assert!(
        !listed.shares(&appended, last),
        "a row put last copies the last chunk"
    );
    assert!(listed.shares(&appended, 0), "and no other");
}

#[test]
fn rows_gathered_and_rows_put_one_by_one_are_the_same_list() {
    for count in [
        0,
        1,
        CHUNK as u64 - 1,
        CHUNK as u64,
        CHUNK as u64 + 1,
        1_000,
    ] {
        let gathered: Listed<Accounts> = (0..count).map(row).collect();
        let mut put = Listed::<Accounts>::default();
        for n in 0..count {
            put.push(row(n));
        }
        assert!(gathered == put, "{count} rows");
        let rows: Vec<_> = (0..count).map(row).collect();
        assert!(same(&gathered, &rows), "{count} rows gathered");
    }
}

#[test]
fn two_lists_are_the_same_only_with_the_same_rows_at_the_same_positions() {
    let one: Listed<Accounts> = (0..100).map(row).collect();
    let mut other = one.clone();
    assert!(one == other);
    other.set(70, row(70));
    assert!(one == other, "a row written as it was");
    other.set(70, row(71));
    assert!(one != other, "another row at a position");
    let longer: Listed<Accounts> = (0..101).map(row).collect();
    assert!(one != longer && longer != one, "a row more");
    let turned: Listed<Accounts> = (0..100).rev().map(row).collect();
    assert!(one != turned, "the same rows in another order");
}

#[test]
fn a_list_is_written_as_prost_writes_its_rows_as_a_repeated_field() {
    for count in [0, 1, 63, 64, 65, 300] {
        let rows: Vec<_> = (0..count).map(row).collect();
        let listed: Listed<Accounts> = rows.iter().cloned().collect();
        let (_, ours) = written(&listed);
        assert_eq!(
            ours,
            prost_whole(&proto::State::default(), &rows),
            "{count} rows"
        );
    }
}
