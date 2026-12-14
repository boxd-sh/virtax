//! What the store can hold of a row, checked before a row goes into a write.
//!
//! fjall asserts on a caller's bytes as it puts them in a write, and an
//! assert there ends the keeper's thread: a key must not be empty, nor
//! longer than [`LONGEST_KEY`]; a value must not be longer than
//! [`LONGEST_VALUE`] (fjall's `batch/item.rs`, lsm-tree's `key.rs` and
//! `vlog/blob_file/writer.rs`). Every row is checked here first, so that a
//! keep the store cannot write fails in words.

use std::io;

use crate::state::keys::{EachKept, Kept, KeptRows, each_kept, key_bytes};
use crate::state::{PoolPlaces, Rows, State, Touched};

/// The longest key the store keeps, in bytes.
pub(crate) const LONGEST_KEY: usize = u16::MAX as usize;

/// The longest value the store keeps, in bytes.
pub(crate) const LONGEST_VALUE: usize = u32::MAX as usize;

/// A row the store cannot keep.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Unkeepable {
    #[error("a row of {kind} has an empty key, which the store cannot keep")]
    EmptyKey { kind: String },
    #[error(
        "a row of {kind} has a key of {length} bytes, longer than the {LONGEST_KEY} bytes the store keeps"
    )]
    LongKey { kind: String, length: usize },
    #[error(
        "a row of {kind} is {length} bytes, longer than the {LONGEST_VALUE} bytes the store keeps"
    )]
    LongValue { kind: String, length: usize },
}

impl From<Unkeepable> for io::Error {
    fn from(unkeepable: Unkeepable) -> Self {
        io::Error::other(unkeepable)
    }
}

/// Whether the store can keep `key` as a key of `kind`.
pub(crate) fn key(kind: &str, key: &[u8]) -> Result<(), Unkeepable> {
    if key.is_empty() {
        return Err(Unkeepable::EmptyKey { kind: kind.into() });
    }
    if key.len() > LONGEST_KEY {
        return Err(Unkeepable::LongKey {
            kind: kind.into(),
            length: key.len(),
        });
    }
    Ok(())
}

/// Whether the store can keep `value` under `key` as a row of `kind`.
pub(crate) fn row(kind: &str, key: &[u8], value: &[u8]) -> Result<(), Unkeepable> {
    self::key(kind, key)?;
    if value.len() > LONGEST_VALUE {
        return Err(Unkeepable::LongValue {
            kind: kind.into(),
            length: value.len(),
        });
    }
    Ok(())
}

/// Whether a key could be in the store: one that could not was never
/// written, and its taking out is no write.
pub(crate) fn could_be_kept(key: &[u8]) -> bool {
    !key.is_empty() && key.len() <= LONGEST_KEY
}

/// The first row the changes that touched `touched` put, `state` after
/// them, whose key the store cannot keep: what the door of the cluster
/// refuses, before such a change is proposed.
pub(crate) fn unkeepable_key(state: &State, touched: &Touched) -> Option<Unkeepable> {
    struct Looking<'a> {
        state: &'a State,
        touched: &'a Touched,
    }
    impl EachKept for Looking<'_> {
        type Error = Unkeepable;

        fn kind<K: Kept>(&mut self) -> Result<(), Unkeepable> {
            match self.touched.of::<K>() {
                None => Ok(()),
                Some(Rows::Changed(written)) => written
                    .iter()
                    .filter(|(_, wrote)| wrote.after.is_some())
                    .try_for_each(|(key, _)| self::key(K::FIELD, &key_bytes(key))),
                Some(Rows::Whole) => self
                    .state
                    .holding::<K>()
                    .keyed()
                    .try_for_each(|(key, _)| self::key(K::FIELD, &key_bytes(&key))),
            }
        }
    }
    let mut looking = Looking { state, touched };
    if let Err(unkeepable) = each_kept(&mut looking) {
        return Some(unkeepable);
    }
    let places = super::places::PLACES;
    let found = match touched.of::<PoolPlaces>() {
        None => Ok(()),
        Some(Rows::Changed(written)) => written
            .values()
            .filter_map(|wrote| wrote.after.as_ref())
            .try_for_each(|placed| {
                self::key(places, &key_bytes(&(placed.row.on.clone(), placed.row.at)))
            }),
        Some(Rows::Whole) => state
            .runs()
            .rows()
            .try_for_each(|(key, _)| self::key(places, &key_bytes(key))),
    };
    found.err()
}
