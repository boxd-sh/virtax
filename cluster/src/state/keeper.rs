//! The state kept row by row in a store of its own: a keyspace for each kind
//! kept row by row ([`super::keys`]), named by the kind's field, and the
//! keyspace `#meta`, which holds the position the rows stand for and the
//! rest of the state (with every kind held but not yet kept row by row)
//! written whole. A keep is one write of the store: the rows its changes
//! touched, the rest and the position, synced before it is said kept, so
//! that a store read back is the state at one position, never a part of
//! two.
//!
//! What `#meta` holds, each value led by one byte that names its form:
//! `position`, form 1, then the position as JSON (`applied` and
//! `membership`, as openraft's serde writes them); `rest`, form 1, then the
//! rest written as the whole agreed state is ([`State::encode`]) with no
//! row of a kind kept row by row. A store whose position is not there holds
//! nothing yet.
//!
//! The store keeps no order but the keys': read back, every kind stands in
//! the order of its keys, so the store holds the state only from rules 5,
//! where every kind stands so in memory too.
//!
//! Driven by tests alone: no node keeps its state here yet.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

use fjall::{Database, Keyspace, KeyspaceCreateOptions, PersistMode, Readable};
use openraft::type_config::alias::{LogIdOf, StoredMembershipOf};

use super::keys::Kept;
use super::keys::{
    EachKept, KEPT, KeptRows, KeyUnread, NotHeld, each_kept, from_key_bytes, from_record,
    key_bytes, record,
};
use super::{Registered, Rows, State, Touched, Unreadable};
use crate::raft::Types;

/// The keyspace of what is not a kind's row.
pub(crate) const META: &str = "#meta";
/// The key in [`META`] of the position the store stands for.
const POSITION: &[u8] = b"position";
/// The key in [`META`] of the rest, written whole.
const REST: &[u8] = b"rest";
/// The first byte of the position's value: its form.
pub(crate) const POSITION_FORM: u8 = 1;
/// The first byte of the rest's value: its form.
pub(crate) const REST_FORM: u8 = 1;

/// The first rules under which every kind stands in the order of its keys,
/// in memory as in the store: a store, which keeps no other order, holds
/// the state only from them.
pub(crate) const KEY_ORDER: u32 = 5;

/// Which states a read takes.
#[derive(Clone, Copy)]
enum Taking {
    /// Only those at [`KEY_ORDER`] or higher: what a node reads.
    FromKeyOrder,
    /// Any, each kind's rows in the order of their keys whatever order the
    /// state they were kept from had them in: for the tests of rules below
    /// [`KEY_ORDER`], which compare each kind's rows as a set, and for the
    /// power-cut rig, which keeps their logs.
    #[cfg(any(test, feature = "keeper-rig"))]
    InKeyOrder,
}

/// How much journal the store keeps before fjall flushes what holds the
/// oldest journal file, as the log does.
const JOURNAL: u64 = 64 << 20;

/// The position a keep stands for: the last entry applied, and the
/// membership as of it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KeptAt {
    pub applied: Option<LogIdOf<Types>>,
    pub membership: StoredMembershipOf<Types>,
}

/// What a keep wrote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Wrote {
    /// Rows put, new or replacing the row kept under their key.
    pub(crate) put: u64,
    /// Rows taken out.
    pub(crate) removed: u64,
    /// The bytes of the rest, written whole.
    pub(crate) rest: u64,
}

/// Why a store is not read: it is not opened, and nothing is made anew over
/// it.
#[derive(Debug, thiserror::Error)]
pub(crate) enum StoreUnreadable {
    #[error("the store cannot be read: {0}")]
    Store(#[from] fjall::Error),
    #[error("the store holds {what} but no position")]
    NoPosition { what: String },
    #[error("the store holds a position but no rest")]
    NoRest,
    #[error("the store's {what} is in form {form:?}, which this build does not read")]
    Form {
        what: &'static str,
        form: Option<u8>,
    },
    #[error("the store's position cannot be read: {0}")]
    Position(#[from] serde_json::Error),
    #[error("the store's rest: {0}")]
    Rest(Unreadable),
    #[error(
        "the store holds a state at rules {rules}; a store is read only from rules {KEY_ORDER}, where every kind stands in the order of its keys"
    )]
    BeforeKeyOrder { rules: u32 },
    #[error(
        "the store keeps the rows of {field} whole with the rest, and this build keeps them row by row"
    )]
    WholeAndRows { field: &'static str },
    #[error("the store keeps {name} row by row, which this build does not")]
    Unknown { name: String },
    #[error("{field}: a key cannot be read: {error}")]
    Key {
        field: &'static str,
        error: KeyUnread,
    },
    #[error("{field}: the row under key {key} cannot be read: {error}")]
    Record {
        field: &'static str,
        key: String,
        error: prost::DecodeError,
    },
    #[error("{field}: {error}")]
    Rows { field: &'static str, error: NotHeld },
}

impl From<StoreUnreadable> for io::Error {
    fn from(unreadable: StoreUnreadable) -> Self {
        io::Error::other(format!(
            "{unreadable}; it is not opened, and a person must look at it"
        ))
    }
}

/// The state's store, kept row by row.
pub(crate) struct Keeper {
    database: Database,
    meta: Keyspace,
    kinds: BTreeMap<&'static str, Keyspace>,
    #[cfg(test)]
    fail_before_commit: bool,
    /// How a keep's write is made durable before it is said kept: synced,
    /// but for the power-cut rig's seeded fault.
    durability: PersistMode,
}

fn io(error: fjall::Error) -> io::Error {
    io::Error::other(error)
}

struct Opening<'a> {
    database: &'a Database,
    kinds: BTreeMap<&'static str, Keyspace>,
}

impl EachKept for Opening<'_> {
    type Error = fjall::Error;

    fn kind<K: Kept>(&mut self) -> Result<(), fjall::Error> {
        let keyspace = self
            .database
            .keyspace(K::FIELD, KeyspaceCreateOptions::default)?;
        self.kinds.insert(K::FIELD, keyspace);
        Ok(())
    }
}

impl Keeper {
    /// Opens the store at `at`, made whole beside its place first when there
    /// is none. A store that keeps rows of a kind this build does not keep
    /// row by row is refused.
    pub(crate) fn open(at: &Path) -> io::Result<Self> {
        crate::raft::made::whole(at, |making| Self::found(making).map(drop))?;
        let keeper = Self::found(at)?;
        keeper.unknown()?;
        Ok(keeper)
    }

    fn found(at: &Path) -> io::Result<Self> {
        let database = Database::builder(at)
            .max_journaling_size(JOURNAL)
            .open()
            .map_err(io)?;
        let meta = database
            .keyspace(META, KeyspaceCreateOptions::default)
            .map_err(io)?;
        let mut opening = Opening {
            database: &database,
            kinds: BTreeMap::new(),
        };
        each_kept(&mut opening).map_err(io)?;
        let kinds = opening.kinds;
        Ok(Self {
            database,
            meta,
            kinds,
            durability: PersistMode::SyncAll,
            #[cfg(test)]
            fail_before_commit: false,
        })
    }

    /// Refuses a store that holds rows in a keyspace this build does not
    /// write: a kind kept row by row by a build after it. An empty one, a
    /// kind that starts empty, is let be.
    fn unknown(&self) -> Result<(), StoreUnreadable> {
        for name in self.database.list_keyspace_names() {
            let name: &str = &name;
            if name == META || self.kinds.contains_key(name) {
                continue;
            }
            let keyspace = self
                .database
                .keyspace(name, KeyspaceCreateOptions::default)?;
            if !keyspace.is_empty()? {
                return Err(StoreUnreadable::Unknown {
                    name: name.to_owned(),
                });
            }
        }
        Ok(())
    }

    /// The names of the keyspaces this build writes.
    pub(crate) fn names(&self) -> Vec<&str> {
        std::iter::once(META)
            .chain(self.kinds.keys().copied())
            .collect()
    }

    /// Keeps `state`, which stands at `at`, in one write of the store
    /// synced to disk: the rows `touched` names for each kind kept row by
    /// row (all that `state` holds of a kind taken in whole, and the taking
    /// out of what the store has beyond them), the rest whole and the
    /// position. `touched` is what the changes since the last keep touched,
    /// laid over one another ([`Touched::then`]); `state` is the state after
    /// the last of them.
    pub(crate) fn keep(
        &mut self,
        at: &KeptAt,
        touched: &Touched,
        state: &State,
    ) -> io::Result<Wrote> {
        let mut batch = self.database.batch().durability(Some(self.durability));
        let mut writing = Writing {
            kinds: &self.kinds,
            batch: &mut batch,
            touched,
            state,
            wrote: Wrote::default(),
        };
        each_kept(&mut writing).map_err(io)?;
        let mut wrote = writing.wrote;
        let rest = state.encode_but(KEPT);
        wrote.rest = rest.len() as u64;
        batch.insert(&self.meta, REST, formed(REST_FORM, &rest));
        let position = serde_json::to_vec(at).map_err(io::Error::other)?;
        batch.insert(&self.meta, POSITION, formed(POSITION_FORM, &position));
        #[cfg(test)]
        if self.fail_before_commit {
            return Err(io::Error::other(
                "the keep fails before its write, for a test",
            ));
        }
        batch.commit().map_err(io)?;
        Ok(wrote)
    }

    /// Makes the next keeps fail before their write is made, for the tests
    /// of a keep cut off.
    #[cfg(test)]
    pub(crate) fn failing(&mut self) {
        self.fail_before_commit = true;
    }

    /// Makes the next keeps say they are kept before their write is synced:
    /// the power-cut rig's seeded fault, which its run must find.
    #[cfg(feature = "keeper-rig")]
    pub(crate) fn unsynced(&mut self) {
        self.durability = PersistMode::Buffer;
    }

    /// Writes what the memtables hold into the store's tables, for the
    /// tests that spoil a value there.
    #[cfg(test)]
    pub(crate) fn flush(&self) -> io::Result<()> {
        for keyspace in self.kinds.values().chain([&self.meta]) {
            keyspace.rotate_memtable_and_wait().map_err(io)?;
        }
        Ok(())
    }

    /// The position the store stands for, `None` when it holds nothing yet.
    pub(crate) fn position(&self) -> Result<Option<KeptAt>, StoreUnreadable> {
        let snapshot = self.database.snapshot();
        Self::position_in(&snapshot, &self.meta)
    }

    fn position_in(
        snapshot: &fjall::Snapshot,
        meta: &Keyspace,
    ) -> Result<Option<KeptAt>, StoreUnreadable> {
        let Some(value) = snapshot.get(meta, POSITION)? else {
            return Ok(None);
        };
        let position = unformed("position", POSITION_FORM, &value)?;
        Ok(Some(serde_json::from_slice(position)?))
    }

    /// The state the store holds and the position it stands for, read from
    /// one snapshot of the store; `None` when it holds nothing yet. Every
    /// kind comes in the order of its keys, as a state stands from rules
    /// [`KEY_ORDER`], and the store keeps no other order: a state at lower
    /// rules is refused, as is anything in the store that a keep does not
    /// write, in words.
    pub(crate) fn read(&self) -> Result<Option<(KeptAt, State)>, StoreUnreadable> {
        self.read_taking(Taking::FromKeyOrder)
    }

    /// [`Keeper::read`] at any rules, each kind's rows in the order of their
    /// keys whatever order the state that was kept had them in: equal to that
    /// state only when each kind's rows are compared as a set.
    #[cfg(any(test, feature = "keeper-rig"))]
    pub(crate) fn read_in_key_order(&self) -> Result<Option<(KeptAt, State)>, StoreUnreadable> {
        self.read_taking(Taking::InKeyOrder)
    }

    fn read_taking(&self, taking: Taking) -> Result<Option<(KeptAt, State)>, StoreUnreadable> {
        let snapshot = self.database.snapshot();
        let Some(at) = Self::position_in(&snapshot, &self.meta)? else {
            return match self.holding_anything(&snapshot)? {
                Some(what) => Err(StoreUnreadable::NoPosition { what }),
                None => Ok(None),
            };
        };
        let Some(rest) = snapshot.get(&self.meta, REST)? else {
            return Err(StoreUnreadable::NoRest);
        };
        let rest =
            State::decode(unformed("rest", REST_FORM, &rest)?).map_err(StoreUnreadable::Rest)?;
        let rules = crate::rules_of(&rest);
        match taking {
            Taking::FromKeyOrder if rules < KEY_ORDER => {
                return Err(StoreUnreadable::BeforeKeyOrder { rules });
            }
            Taking::FromKeyOrder => {}
            #[cfg(any(test, feature = "keeper-rig"))]
            Taking::InKeyOrder => {}
        }
        for field in KEPT {
            if rest.rows_of(field).is_some_and(|rows| rows > 0) {
                return Err(StoreUnreadable::WholeAndRows { field });
            }
        }
        let state = rest.with_holdings(|tables| {
            each_kept(&mut Reading {
                kinds: &self.kinds,
                snapshot: &snapshot,
                tables,
            })
        })?;
        Ok(Some((at, state)))
    }

    /// What the store holds beside a position, in words: the rest, or the
    /// first kind with a row.
    fn holding_anything(
        &self,
        snapshot: &fjall::Snapshot,
    ) -> Result<Option<String>, StoreUnreadable> {
        if snapshot.get(&self.meta, REST)?.is_some() {
            return Ok(Some(String::from("the rest")));
        }
        for (field, keyspace) in &self.kinds {
            if !snapshot.is_empty(keyspace)? {
                return Ok(Some(format!("rows of {field}")));
            }
        }
        Ok(None)
    }
}

fn formed(form: u8, value: &[u8]) -> Vec<u8> {
    let mut formed = Vec::with_capacity(value.len() + 1);
    formed.push(form);
    formed.extend_from_slice(value);
    formed
}

fn unformed<'a>(
    what: &'static str,
    form: u8,
    value: &'a [u8],
) -> Result<&'a [u8], StoreUnreadable> {
    match value.split_first() {
        Some((first, value)) if *first == form => Ok(value),
        found => Err(StoreUnreadable::Form {
            what,
            form: found.map(|(first, _)| *first),
        }),
    }
}

struct Writing<'a> {
    kinds: &'a BTreeMap<&'static str, Keyspace>,
    batch: &'a mut fjall::OwnedWriteBatch,
    touched: &'a Touched,
    state: &'a State,
    wrote: Wrote,
}

impl EachKept for Writing<'_> {
    type Error = fjall::Error;

    fn kind<K: Kept>(&mut self) -> Result<(), fjall::Error> {
        let keyspace = &self.kinds[K::FIELD];
        match self.touched.of::<K>() {
            None => {}
            Some(Rows::Changed(written)) => {
                for (key, wrote) in written {
                    match &wrote.after {
                        Some(placed) => {
                            self.batch
                                .insert(keyspace, key_bytes(key), record(&placed.row));
                            self.wrote.put += 1;
                        }
                        None => {
                            self.batch.remove(keyspace, key_bytes(key));
                            self.wrote.removed += 1;
                        }
                    }
                }
            }
            Some(Rows::Whole) => {
                let holding = self.state.holding::<K>();
                let mut held = BTreeSet::new();
                for (key, row) in holding.keyed() {
                    let key = key_bytes(&key);
                    self.batch.insert(keyspace, key.clone(), record(row));
                    held.insert(key);
                    self.wrote.put += 1;
                }
                for kept in keyspace.iter() {
                    let key = kept.key()?;
                    if !held.contains(&*key) {
                        self.batch.remove(keyspace, key);
                        self.wrote.removed += 1;
                    }
                }
            }
        }
        Ok(())
    }
}

struct Reading<'a> {
    kinds: &'a BTreeMap<&'static str, Keyspace>,
    snapshot: &'a fjall::Snapshot,
    tables: &'a mut super::Tables,
}

impl EachKept for Reading<'_> {
    type Error = StoreUnreadable;

    fn kind<K: Kept>(&mut self) -> Result<(), StoreUnreadable> {
        let field = K::FIELD;
        let mut rows = Vec::new();
        for kept in self.snapshot.iter(&self.kinds[field]) {
            let (key, value) = kept.into_inner()?;
            let key: K::Key =
                from_key_bytes(&key).map_err(|error| StoreUnreadable::Key { field, error })?;
            let row = from_record(&value).map_err(|error| StoreUnreadable::Record {
                field,
                key: format!("{key:?}"),
                error,
            })?;
            rows.push((key, row));
        }
        let holding = <K::Holding as KeptRows>::from_keyed(rows)
            .map_err(|error| StoreUnreadable::Rows { field, error })?;
        *<K as Registered>::holding_mut(self.tables) = holding;
        Ok(())
    }
}
