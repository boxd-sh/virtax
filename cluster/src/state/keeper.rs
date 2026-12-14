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
//! row of a kind kept row by row; `check`, where the check of the store a
//! part at a time goes on ([`check`]). A store whose position is not there
//! holds nothing yet.
//!
//! The store keeps no order but the keys': read back, every kind stands in
//! the order of its keys, so the store holds the state only from rules 5,
//! where every kind stands so in memory too.
//!
//! Driven by tests alone: no node keeps its state here yet.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use fjall::{Database, Keyspace, KeyspaceCreateOptions, PersistMode, Readable};
use openraft::type_config::alias::{LogIdOf, StoredMembershipOf};

use super::keys::Kept;
use super::keys::{
    EachKept, KEPT, KeptRows, KeyUnread, NotHeld, each_kept, from_key_bytes, from_record,
    key_bytes, record,
};
use super::streamed::Summed;
use super::{Registered, Rows, State, Touched, Unreadable};
use crate::raft::Types;

mod check;
mod places;

/// The keyspace of what is not a kind's row.
pub(crate) const META: &str = "#meta";
/// The key in [`META`] of the position the store stands for.
const POSITION: &[u8] = b"position";
/// The key in [`META`] of the rest, written whole.
pub(crate) const REST: &[u8] = b"rest";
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

/// `place` with `suffix` after its name, beside it.
fn beside(place: &Path, suffix: &str) -> std::path::PathBuf {
    let mut name = place.file_name().unwrap_or_default().to_owned();
    name.push(suffix);
    place.with_file_name(name)
}

/// How many rows one write of the raise's first fill holds, at most.
const FILL_ROWS: u64 = 10_000;

/// How much journal the store keeps before what holds it is flushed to the
/// store's tables and the journal let go of. fjall weighs its own bound only
/// when a flush runs, and a flush runs only when one kind's memtable passes
/// 64 MiB: with the rows spread over every kind kept, none may ever pass it,
/// and the journal and the memtables grow without end. So a keep that finds
/// the journal past this flushes every kind itself ([`Keeper::bound_journal`]).
pub(crate) const JOURNAL: u64 = 64 << 20;

/// How long after the kinds were last flushed a sealed journal still held
/// has them flushed again, at the soonest: in between, a keep asks nothing.
#[cfg(not(test))]
const HELD_AGAIN: Duration = Duration::from_secs(10);
#[cfg(test)]
pub(crate) const HELD_AGAIN: Duration = Duration::from_secs(1);

/// The key a keep writes in every keyspace kept before flushing them again
/// for a sealed journal still held: taken out, or put back as it is when a
/// row is kept under it, so that no row changes.
const MARK: &[u8] = b"\xffjournal";

#[cfg(test)]
thread_local! {
    /// The bound fjall weighs itself for the stores this thread opens: the
    /// tests of a kind flushed late set it past reach, so that only a keep's
    /// bound lets a journal go.
    pub(crate) static FJALL_JOURNAL: std::cell::Cell<u64> = const { std::cell::Cell::new(JOURNAL) };
}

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
    #[error("the pool's places: the run kept under key {key} cannot be read: {why}")]
    Run { key: String, why: &'static str },
}

/// What the rest written whole leaves out: every kind kept row by row, and
/// the pool's places, kept as runs.
pub(crate) fn apart() -> Vec<&'static str> {
    KEPT.iter().copied().chain([places::PLACES]).collect()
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
    /// When the keyspaces were last flushed for the journal's bound.
    flushed: Option<Instant>,
    /// How many times a sealed journal held had every keyspace marked.
    #[cfg(test)]
    marked: u32,
    /// The kind the next flushes of every kind leave out, as one whose
    /// memtable was empty then and is written before the journal is sealed.
    #[cfg(test)]
    late: Option<&'static str>,
    /// The kind every flush and every mark leaves out until it is let go,
    /// so that a sealed journal stays held.
    #[cfg(test)]
    apart: Option<&'static str>,
    /// Whether the next flushes of every kind fail.
    #[cfg(test)]
    fail_bound: bool,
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
    /// How many keyspaces the open made: kinds a build before this one did
    /// not keep row by row.
    made: usize,
}

impl EachKept for Opening<'_> {
    type Error = fjall::Error;

    fn kind<K: Kept>(&mut self) -> Result<(), fjall::Error> {
        if !self.database.keyspace_exists(K::FIELD) {
            self.made += 1;
        }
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
        #[cfg(test)]
        let journaling = FJALL_JOURNAL.get();
        #[cfg(not(test))]
        let journaling = JOURNAL;
        let database = Database::builder(at)
            .max_journaling_size(journaling)
            .open()
            .map_err(io)?;
        let meta = database
            .keyspace(META, KeyspaceCreateOptions::default)
            .map_err(io)?;
        let mut opening = Opening {
            database: &database,
            kinds: BTreeMap::new(),
            made: 0,
        };
        each_kept(&mut opening).map_err(io)?;
        if !database.keyspace_exists(places::PLACES) {
            opening.made += 1;
        }
        let runs = database
            .keyspace(places::PLACES, KeyspaceCreateOptions::default)
            .map_err(io)?;
        opening.kinds.insert(places::PLACES, runs);
        let (kinds, made) = (opening.kinds, opening.made);
        if made > 0 {
            database.persist(PersistMode::SyncAll).map_err(io)?;
            tracing::info!(at = %at.display(), made, "keyspaces this build keeps are made in a store kept before it, and synced before any keep");
        }
        Ok(Self {
            database,
            meta,
            kinds,
            durability: PersistMode::SyncAll,
            #[cfg(test)]
            fail_before_commit: false,
            flushed: None,
            #[cfg(test)]
            marked: 0,
            #[cfg(test)]
            late: None,
            #[cfg(test)]
            apart: None,
            #[cfg(test)]
            fail_bound: false,
        })
    }

    /// The raise's first fill: every row of `state` and its rest, kept at
    /// `at`, written into a store made beside its place in as many writes as
    /// it takes, the position in the last, and only then put at its place.
    /// A fill stopped part way leaves nothing at the place, and what it left
    /// beside is removed by the next fill: until a store is at its place the
    /// node keeps its state elsewhere, so nothing in it was ever said kept.
    pub(crate) fn fill(place: &Path, at: &KeptAt, state: &State) -> io::Result<Self> {
        let making = crate::raft::made::making(place)?;
        if !crate::raft::made::finished(place)? && making.try_exists()? {
            std::fs::remove_dir_all(&making)?;
        }
        crate::raft::made::whole(place, |making| {
            let keeper = Self::found(making)?;
            let mut filling = Filling {
                database: &keeper.database,
                kinds: &keeper.kinds,
                state,
                batch: keeper
                    .database
                    .batch()
                    .durability(Some(PersistMode::SyncAll)),
                rows: 0,
            };
            each_kept(&mut filling).map_err(io)?;
            filling.places(&keeper.kinds[places::PLACES]).map_err(io)?;
            let mut last = filling.batch;
            let rest = state.encode_but(&apart());
            last.insert(&keeper.meta, REST, formed(REST_FORM, &rest));
            let position = serde_json::to_vec(at).map_err(io::Error::other)?;
            last.insert(&keeper.meta, POSITION, formed(POSITION_FORM, &position));
            last.commit().map_err(io)
        })?;
        Self::open(place)
    }

    /// A store holding `state` whole at `at` in place of this one, as a
    /// snapshot installed asks: filled beside under the name `<place>.next`
    /// in as many writes as it takes ([`Keeper::fill`]), then put at the
    /// place while this one is moved to `<place>.old` and removed. A stop
    /// between the two moves leaves no store at the place and the old one
    /// beside it, which [`Keeper::recovered`] puts back.
    pub(crate) fn replaced(self, place: &Path, at: &KeptAt, state: &State) -> io::Result<Self> {
        drop(self);
        let (next, old) = (beside(place, ".next"), beside(place, ".old"));
        if next.try_exists()? {
            std::fs::remove_dir_all(&next)?;
        }
        drop(Self::fill(&next, at, state)?);
        std::fs::rename(place, &old)?;
        std::fs::rename(&next, place)?;
        if let Some(parent) = place.parent() {
            std::fs::File::open(parent)?.sync_all()?;
        }
        if let Err(error) = std::fs::remove_dir_all(&old) {
            tracing::warn!(at = %old.display(), %error, "a store replaced could not be removed");
        }
        Self::open(place)
    }

    /// Puts the store at `received` (a state sent row by row, written whole
    /// and checked) at `place` in place of the one there, as
    /// [`Keeper::replaced`] puts a store it filled: the one there is moved to
    /// `<place>.old` and removed, so that a stop between the two moves is
    /// put right by [`Keeper::recovered`].
    pub(crate) fn installed_from(place: &Path, received: &Path) -> io::Result<Self> {
        let old = beside(place, ".old");
        if old.try_exists()? {
            std::fs::remove_dir_all(&old)?;
        }
        if place.try_exists()? {
            std::fs::rename(place, &old)?;
        }
        std::fs::rename(received, place)?;
        if let Some(parent) = place.parent() {
            std::fs::File::open(parent)?.sync_all()?;
        }
        if old.try_exists()?
            && let Err(error) = std::fs::remove_dir_all(&old)
        {
            tracing::warn!(at = %old.display(), %error, "a store replaced could not be removed");
        }
        Self::open(place)
    }

    /// Puts back a store a replacement moved aside and was stopped before
    /// it put the new one at its place, and removes a replacement filled
    /// part way: what a stop in [`Keeper::replaced`] leaves.
    pub(crate) fn recovered(place: &Path) -> io::Result<()> {
        let (next, old) = (beside(place, ".next"), beside(place, ".old"));
        if !crate::raft::made::finished(place)? && crate::raft::made::finished(&old)? {
            std::fs::rename(&old, place)?;
            if let Some(parent) = place.parent() {
                std::fs::File::open(parent)?.sync_all()?;
            }
            tracing::warn!(at = %place.display(), "a store whose replacement was stopped is put back");
        }
        for leftover in [next, old] {
            if leftover.try_exists()? {
                std::fs::remove_dir_all(&leftover)?;
            }
        }
        Ok(())
    }

    /// A store at `place` to write a state sent row by row into: whatever
    /// a receiving stopped part way left there is removed first. Nothing
    /// in it is read until [`Receiving::finish`] has written its position.
    pub(crate) fn receive(place: &Path) -> io::Result<Receiving> {
        if place.try_exists()? {
            std::fs::remove_dir_all(place)?;
        }
        let keeper = Self::found(place)?;
        Ok(Receiving {
            keeper,
            counts: BTreeMap::new(),
            summed: Summed::new(),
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
    #[cfg(test)]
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
        writing
            .places(&self.kinds[places::PLACES])
            .map_err(io::Error::other)?;
        let mut wrote = writing.wrote;
        let rest = state.encode_but(&apart());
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
        if let Err(error) = self.bound_journal() {
            tracing::warn!(%error, "the store's journal is past its bound and its kinds could not be flushed: the keep is kept, and the next keep flushes them");
        }
        Ok(wrote)
    }

    /// Flushes every kind's memtable when the journal, sealed files and the
    /// one written included, is past [`JOURNAL`], so that fjall seals the
    /// journal and lets it go once the flushes end. A file's length is at
    /// least what fjall lays out for one, so past [`JOURNAL`] the journal
    /// written holds more than fjall seals at. Nothing is asked while a
    /// flush waits to be run.
    ///
    /// fjall lets a sealed journal go only once every keyspace written in it
    /// holds a table at least as late as its last write there. Compaction
    /// can take that table away: a kind whose rows were put and taken out
    /// is left with older tables or none, and with nothing in memory it is
    /// never flushed again. So while a sealed journal is held, at most once
    /// in [`HELD_AGAIN`], every keyspace is first given one write that
    /// changes no row ([`Keeper::mark`]), and each is flushed past it. That
    /// is every keyspace in the store, not only those this build keeps: one
    /// of a later build, left empty after a roll back, holds the journal as
    /// well.
    fn bound_journal(&mut self) -> io::Result<()> {
        if self.database.outstanding_flushes() > 0
            || self.database.journal_disk_space().map_err(io)? <= JOURNAL
        {
            return Ok(());
        }
        let held = self.database.journal_count() > 1;
        if held && self.flushed.is_some_and(|at| at.elapsed() < HELD_AGAIN) {
            return Ok(());
        }
        self.flushed = Some(Instant::now());
        #[cfg(test)]
        if std::mem::take(&mut self.fail_bound) {
            return Err(io::Error::other("the flushes fail, for a test"));
        }
        let keyspaces = self.keyspaces()?;
        #[cfg(test)]
        let keyspaces = keyspaces
            .into_iter()
            .filter(|(name, _)| self.apart != Some(name.as_str()))
            .collect::<Vec<_>>();
        if held {
            self.mark(&keyspaces)?;
        }
        #[cfg(test)]
        let late = self.late.take();
        #[cfg(test)]
        let keyspaces = keyspaces
            .into_iter()
            .filter(|(name, _)| late != Some(name.as_str()))
            .collect::<Vec<_>>();
        for (_, keyspace) in keyspaces {
            keyspace.rotate_memtable().map_err(io)?;
        }
        Ok(())
    }

    /// Every keyspace in the store: the kinds this build keeps, meta, and
    /// any a later build made.
    fn keyspaces(&self) -> io::Result<Vec<(String, Keyspace)>> {
        self.database
            .list_keyspace_names()
            .into_iter()
            .map(|name| {
                let keyspace = self
                    .database
                    .keyspace(&name, KeyspaceCreateOptions::default)
                    .map_err(io)?;
                Ok((String::from(&*name), keyspace))
            })
            .collect()
    }

    /// One write of [`MARK`] in each of `keyspaces`, which changes no row.
    fn mark(&mut self, keyspaces: &[(String, Keyspace)]) -> io::Result<()> {
        #[cfg(test)]
        {
            self.marked += 1;
        }
        let mut batch = self.database.batch();
        for (_, keyspace) in keyspaces {
            match keyspace.get(MARK).map_err(io)? {
                Some(value) => batch.insert(keyspace, MARK, value),
                None => batch.remove(keyspace, MARK),
            }
        }
        batch.commit().map_err(io)
    }

    /// How many tables the keyspace of `field` holds, for the tests of a
    /// kind's tables compacted away.
    #[cfg(test)]
    pub(crate) fn tables(&self, field: &str) -> usize {
        self.kinds[field].table_count()
    }

    /// How many times a sealed journal held had every keyspace marked, for
    /// the tests of the rounds' limit.
    #[cfg(test)]
    pub(crate) fn marked(&self) -> u32 {
        self.marked
    }

    /// The value kept under `key` in the keyspace `name`, read as it is,
    /// for the tests of the mark.
    #[cfg(test)]
    pub(crate) fn raw(&self, name: &str, key: &[u8]) -> io::Result<Option<Vec<u8>>> {
        let keyspace = self
            .database
            .keyspace(name, KeyspaceCreateOptions::default)
            .map_err(io)?;
        Ok(keyspace.get(key).map_err(io)?.map(|value| value.to_vec()))
    }

    /// Writes `value` under `key` in the keyspace `name`, made when there is
    /// none, or takes `key` out when `value` is `None`, past any keep: the
    /// tests of the mark write what no keep writes.
    #[cfg(test)]
    pub(crate) fn write_raw(&self, name: &str, key: &[u8], value: Option<&[u8]>) -> io::Result<()> {
        let keyspace = self
            .database
            .keyspace(name, KeyspaceCreateOptions::default)
            .map_err(io)?;
        match value {
            Some(value) => keyspace.insert(key, value),
            None => keyspace.remove(key),
        }
        .map_err(io)
    }

    /// The key a keep marks every keyspace with, for the tests of the mark.
    #[cfg(test)]
    pub(crate) const MARK: &'static [u8] = MARK;

    /// Compacts the keyspace of `field` into its last level, where what was
    /// taken out is dropped, for the tests of a kind's tables compacted away.
    #[cfg(test)]
    pub(crate) fn compact(&self, field: &str) -> io::Result<()> {
        self.kinds[field].major_compact().map_err(io)
    }

    /// Makes the next flushes of every kind leave `field` out, for the
    /// tests of a kind flushed late.
    #[cfg(test)]
    pub(crate) fn flushing_late(&mut self, field: &'static str) {
        self.late = Some(field);
    }

    /// Makes every flush and mark leave `field` out, or none when `None`,
    /// for the tests of a journal held for long.
    #[cfg(test)]
    pub(crate) fn holding_apart(&mut self, field: Option<&'static str>) {
        self.apart = field;
    }

    /// Makes the next flushes of every kind fail, for the tests of a keep
    /// after them.
    #[cfg(test)]
    pub(crate) fn failing_flushes(&mut self) {
        self.fail_bound = true;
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
            Taking::FromKeyOrder if !crate::rules::fifth_number(rules) => {
                return Err(StoreUnreadable::BeforeKeyOrder { rules });
            }
            Taking::FromKeyOrder => {}
            #[cfg(any(test, feature = "keeper-rig"))]
            Taking::InKeyOrder => {}
        }
        for field in apart() {
            if rest.rows_of(field).is_some_and(|rows| rows > 0) {
                return Err(StoreUnreadable::WholeAndRows { field });
            }
        }
        let state = rest.with_holdings(|tables| {
            each_kept(&mut Reading {
                kinds: &self.kinds,
                snapshot: &snapshot,
                tables,
            })?;
            let runs = places::read(&snapshot, &self.kinds[places::PLACES])?;
            *<crate::state::PoolPlaces as super::Registered>::holding_mut(tables) =
                runs.places().collect();
            Ok::<(), StoreUnreadable>(())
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

pub(super) fn formed(form: u8, value: &[u8]) -> Vec<u8> {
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

/// Every row of every kind kept row by row, written [`FILL_ROWS`] at a time.
struct Filling<'a> {
    database: &'a Database,
    kinds: &'a BTreeMap<&'static str, Keyspace>,
    state: &'a State,
    batch: fjall::OwnedWriteBatch,
    rows: u64,
}

impl EachKept for Filling<'_> {
    type Error = fjall::Error;

    fn kind<K: Kept>(&mut self) -> Result<(), fjall::Error> {
        let keyspace = &self.kinds[K::FIELD];
        for (key, row) in self.state.holding::<K>().keyed() {
            self.batch.insert(keyspace, key_bytes(&key), record(row));
            self.rows += 1;
            if self.rows.is_multiple_of(FILL_ROWS) {
                let full = std::mem::replace(
                    &mut self.batch,
                    self.database.batch().durability(Some(PersistMode::SyncAll)),
                );
                full.commit()?;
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

/// A store being written from a state sent row by row.
pub(crate) struct Receiving {
    keeper: Keeper,
    counts: BTreeMap<String, u64>,
    summed: Summed,
}

impl Receiving {
    /// Writes one piece of rows, each `(kind, key, record)`, in one write of
    /// the store. A kind this build does not keep row by row is refused.
    pub(crate) fn rows(
        &mut self,
        rows: impl IntoIterator<Item = (String, Vec<u8>, Vec<u8>)>,
    ) -> io::Result<()> {
        let mut batch = self.keeper.database.batch();
        for (kind, key, value) in rows {
            self.summed.add(&kind, &key, &value);
            let keyspace = match self.keeper.kinds.get(kind.as_str()) {
                Some(keyspace) => keyspace,
                None if kind == META && key == REST => &self.keeper.meta,
                None => {
                    return Err(io::Error::other(format!(
                        "the state sent holds rows of {kind}, which this build does not keep row by row"
                    )));
                }
            };
            batch.insert(keyspace, key, value);
            *self.counts.entry(kind).or_default() += 1;
        }
        batch.commit().map_err(io)
    }

    /// Checks what was written against the trailer's `counts` and
    /// `sha256`, then writes the position `at` and syncs the store: only
    /// then does it hold a state.
    pub(crate) fn finish(
        self,
        at: &KeptAt,
        counts: &BTreeMap<String, u64>,
        sha256: &[u8],
    ) -> io::Result<()> {
        let mut written = self.counts;
        written.retain(|_, rows| *rows > 0);
        let mut told = counts.clone();
        told.retain(|_, rows| *rows > 0);
        if written != told {
            return Err(io::Error::other(format!(
                "the state sent says it holds {told:?} rows, and {written:?} came"
            )));
        }
        if self.summed.finish() != sha256 {
            return Err(io::Error::other(
                "the rows sent do not sum to what the state sent says",
            ));
        }
        let position = serde_json::to_vec(at).map_err(io::Error::other)?;
        let mut last = self
            .keeper
            .database
            .batch()
            .durability(Some(PersistMode::SyncAll));
        last.insert(
            &self.keeper.meta,
            POSITION,
            formed(POSITION_FORM, &position),
        );
        last.commit().map_err(io)
    }
}
