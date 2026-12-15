//! The pool's places in the store, as the fifth rules keep them: a keyspace
//! of their own, named by their field, one row a run ([`crate::state::runs`]).
//! A row's key is the run's pool volume and where it starts, written as keys
//! are, so that the bytes sort as the runs lie; its value, form 1, is the
//! run's length as eight bytes with the larger end first, then the record
//! of the run's first place (its volume, where it lies and its use). A place
//! nobody has is in no row. The rest written whole holds no place.
//!
//! A keep writes again the runs about each place a change touched: the runs
//! kept that hold a place from the one before it to the one after it are
//! taken out, and the state's runs there are put, so that a run split or
//! joined by the changes is kept as the state has it, and nothing else is
//! written.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use fjall::{Keyspace, PersistMode, Readable};

use super::{Filling, StoreUnreadable, Writing, formed, unformed};
use crate::proto;
use crate::state::keys::{from_key_bytes, from_record, key_bytes, record};
use crate::state::runs::{PLACE, Run, RunKey, Runs};
use crate::state::{Field, PoolPlaces, Rows};

/// The keyspace of the pool's places, named by their field.
pub(super) const PLACES: &str = <PoolPlaces as Field>::FIELD;

/// The first byte of a run's value: its form.
const RUN_FORM: u8 = 1;

/// A run's value as it is kept.
pub(super) fn value(key: &RunKey, run: &Run) -> Vec<u8> {
    let mut value = run.length.to_be_bytes().to_vec();
    value.extend(record(&proto::Segment {
        on: key.0.clone(),
        at: key.1,
        r#use: Some(run.r#use.clone()),
    }));
    formed(RUN_FORM, &value)
}

/// A run kept under `key` with `value`, read back.
fn run_of(key: &[u8], value: &[u8]) -> Result<(RunKey, Run), StoreUnreadable> {
    let key: RunKey = from_key_bytes(key).map_err(|error| StoreUnreadable::Key {
        field: PLACES,
        error,
    })?;
    let value = unformed("run of places", RUN_FORM, value)?;
    let unread = |why: &'static str| StoreUnreadable::Run {
        key: format!("{key:?}"),
        why,
    };
    let Some((length, place)) = value.split_at_checked(8) else {
        return Err(unread("its value is shorter than its length"));
    };
    let length = u64::from_be_bytes(
        length
            .try_into()
            .map_err(|_| unread("its length is not eight bytes"))?,
    );
    let place: proto::Segment = from_record(place).map_err(|error| StoreUnreadable::Record {
        field: PLACES,
        key: format!("{key:?}"),
        error,
    })?;
    if length == 0 {
        return Err(unread("it holds no place"));
    }
    if place.on != key.0 || place.at != key.1 {
        return Err(unread("its first place is not where its key says"));
    }
    match place.r#use {
        Some(r#use @ (proto::segment::Use::Held(_) | proto::segment::Use::Sealed(_))) => {
            Ok((key, Run { length, r#use }))
        }
        _ => Err(unread("its places are not held or sealed")),
    }
}

/// The rows of the state's places as a keep writes them, in the order of
/// their keys: what a state sent row by row carries of them.
pub(super) fn rows(state: &crate::state::State) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut rows: Vec<(Vec<u8>, Vec<u8>)> = state
        .runs()
        .rows()
        .map(|(key, run)| (key_bytes(key), value(key, run)))
        .collect();
    rows.sort();
    rows
}

/// Every run kept in `keyspace`, read from `snapshot`.
pub(super) fn read(
    snapshot: &fjall::Snapshot,
    keyspace: &Keyspace,
) -> Result<Runs, StoreUnreadable> {
    let mut rows = Vec::new();
    for kept in snapshot.iter(keyspace) {
        let (key, value) = kept.into_inner()?;
        rows.push(run_of(&key, &value)?);
    }
    Ok(Runs::from_rows(rows))
}

impl Filling<'_> {
    /// Every run of the state's places, [`super::FILL_ROWS`] rows a write.
    pub(super) fn places(&mut self, keyspace: &Keyspace) -> io::Result<()> {
        for (key, run) in self.state.runs().rows() {
            let (key, value) = (key_bytes(key), value(key, run));
            super::bounds::row(PLACES, &key, &value)?;
            self.batch.insert(keyspace, key, value);
            self.rows += 1;
            if self.rows.is_multiple_of(super::FILL_ROWS) {
                let full = std::mem::replace(
                    &mut self.batch,
                    self.database.batch().durability(Some(PersistMode::SyncAll)),
                );
                full.commit().map_err(io::Error::other)?;
            }
        }
        Ok(())
    }
}

impl Writing<'_> {
    /// The runs about each place the changes touched, written again: the
    /// runs kept that hold a place from the one before it to the one after
    /// it taken out, and the state's runs there put. All of them when the
    /// places were taken in whole.
    pub(super) fn places(&mut self, keyspace: &Keyspace) -> io::Result<()> {
        let mut gone: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
        let mut put: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
        match self.touched.of::<PoolPlaces>() {
            None => return Ok(()),
            Some(Rows::Whole) => {
                for kept in keyspace.iter() {
                    let (key, value) = kept.into_inner().map_err(io::Error::other)?;
                    gone.insert(key.to_vec(), value.to_vec());
                }
                for (key, run) in self.state.runs().rows() {
                    put.insert(key_bytes(key), value(key, run));
                }
            }
            Some(Rows::Changed(written)) => {
                let touched: BTreeSet<(String, u64)> = written
                    .values()
                    .flat_map(|wrote| [wrote.before.as_ref(), wrote.after.as_ref()])
                    .flatten()
                    .map(|placed| (placed.row.on.clone(), placed.row.at))
                    .collect();
                for (on, at) in touched {
                    let low = at.saturating_sub(PLACE);
                    let high = at.saturating_add(PLACE);
                    let from = key_bytes(&(on.clone(), 0_u64));
                    let to = key_bytes(&(on.clone(), high));
                    for kept in keyspace.range(from..=to).rev() {
                        let (key, value) = kept.into_inner().map_err(io::Error::other)?;
                        let ((kept_on, start), run) = run_of(&key, &value)?;
                        if kept_on != on {
                            break;
                        }
                        let end = run
                            .length
                            .checked_mul(PLACE)
                            .and_then(|length| start.checked_add(length))
                            .unwrap_or(u64::MAX);
                        if end <= low {
                            break;
                        }
                        gone.insert(key.to_vec(), value.to_vec());
                    }
                    for (key, run) in self
                        .state
                        .runs()
                        .within(&on, low, high.saturating_add(1))
                        .filter(|((_, start), run)| {
                            run.length
                                .checked_mul(PLACE)
                                .and_then(|length| start.checked_add(length))
                                .is_none_or(|end| end > low)
                        })
                    {
                        put.insert(key_bytes(key), value(key, run));
                    }
                }
            }
        }
        for key in gone.keys() {
            if !put.contains_key(key) {
                self.batch.remove(keyspace, key.clone());
                self.wrote.removed += 1;
            }
        }
        for (key, value) in put {
            if gone.get(&key) == Some(&value) {
                continue;
            }
            super::bounds::row(PLACES, &key, &value)?;
            self.batch.insert(keyspace, key, value);
            self.wrote.put += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
