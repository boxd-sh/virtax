//! The cluster's state as a node holds it: the agreed state, its kinds held
//! as tables apart from the rest, and the indexes worked out from those
//! tables, so that applying a change costs by what the change touches. Two
//! states are the same when their rests are and their tables hold the same
//! rows in the same order; the indexes are never encoded nor compared.
//!
//! The pool's places (the state's segments) are read and written only
//! through [`State::segments`] and the calls of `apply::pool`, so that what
//! keeps them can change without the code that applies changes.
//!
//! A kind held as a table ([`kinds`]) has no field in the generated agreed
//! state (`proto::State`, which is only the rest): it is read with
//! [`State::table`] and written with [`State::put`] and [`State::delete`],
//! and written at its place in the agreed state's bytes by
//! [`State::encode`]. A whole state is read only by [`State::decode`]; no
//! message of the protocol holds a `State` field, so the whole state travels
//! as bytes.
//!
//! # How to convert a kind
//!
//! A pull request moves one kind, or a few that are written together:
//!
//! 1. its field's name goes into `HELD` in `cluster/protocol/build.rs`: the
//!    field leaves the generated state, and every use of it stops compiling;
//! 2. in [`kinds`]: the [`Kind`] (field, key, row, indexes, and `keyed` when
//!    a row can lack its key), its field in `Touched`, its [`Held`] and
//!    [`Feeds`] impls, and its line in the `held!` list, the one list of held
//!    kinds that `Tables` and its reading, writing, measuring and
//!    `Tables::derived` are made from, so a kind held is never left out of
//!    one of them. A holding that is not a [`Table`] joins the same list
//!    through [`Holding`];
//! 3. what it feeds: a kind whose rows refer to something worked out from
//!    several kinds ([`Derived`]) feeds it in [`Feeds::feed`], from the row
//!    before and after each write, and its test runs
//!    `tests::derived::fed_is_built_again` for it, so that after every write
//!    of a random run what the writes fed is what the state's bytes build
//!    again;
//! 4. every reader and writer goes through [`State::table`], [`State::put`]
//!    and [`State::delete`]. Where today's code walks the list and its order
//!    reaches an outcome, the agreed bytes or an answer (the kind's identity
//!    sheet says where), it walks [`Table::in_order`] or
//!    [`Table::by_in_order`]; elsewhere a key or an index;
//! 5. its proofs: same_state on every seed and rules against fixtures the
//!    base wrote, an index against a scan after every write, and its seeded
//!    faults in `cluster/tests/same-state/faults.d/<kind>.list`, each caught.
//!
//! # How to add an index
//!
//! An index finds a kind's rows by a value worked out from each row. It is
//! derived: built from the rows whenever a state is taken in, kept in the
//! same put and delete as the rows, and never written anywhere, so adding,
//! changing or removing one needs no migration and no raise of the rules,
//! unless an outcome of applying a change comes to depend on it (then that
//! change of outcome needs the raise, not the index). Each value a row is
//! found under costs one entry: the value and the key, and about 60 bytes
//! of tree around them.
//!
//! Declare it with [`index!`](crate::index) next to the kind, list it in the
//! kind's [`indexes!`](crate::indexes), and ask it through the kind's
//! [`Table`]:
//!
//! ```ignore
//! // plain: one value a row
//! index!(ByWorker on Machines: String = |m| Some(m.on.clone()));
//! // composite, for a paged list in creation order
//! index!(ByMade on Disks: (u64, String) = |d| Some((made_secs(d), d.id.clone())));
//! // several values a row: one entry each
//! index!(ByLabel on Machines: (String, String) = |m| labels(m).map(|(k, v)| (k.clone(), v.clone())));
//! // partial: a row with no value is not in the index
//! index!(FreeByVolume on Places: String = |p| free(p).then(|| p.on.clone()));
//! // unique: a put that would make two rows hold one value is refused
//! index!(unique ByHostname on Hosts: String = |h| Some(h.hostname.clone()));
//!
//! indexes!(MachineIndexes for Machines { ByWorker, ByLabel });
//! indexes!(HostIndexes for Hosts { ByZone; unique ByHostname });
//!
//! let on_w1 = state.table::<Machines>().on::<ByWorker>(&"w1".into());
//! let first: Vec<_> = state.table::<Disks>().page::<ByMade>(None).take(50).collect();
//! let next = first.last().map(|last| last.cursor());
//! let then = state.table::<Disks>().page::<ByMade>(next.as_ref()).take(50);
//! let free = state.table::<Places>().count::<FreeByVolume>(&"storage-1".into());
//! ```
//!
//! Return an `Option` or an iterator from the closure, never a `Vec`: a put
//! then builds nothing for the index but its entry. A read that needs two
//! conditions goes through the narrower index and filters the other. And a
//! test of a read or a change says what it may touch:
//! `assert!(cost_of(|| list()).fits(20, 0))`, at most 20 rows and no
//! walk of a whole kind.

use std::ops::{Deref, DerefMut};

use crate::proto;

pub mod declare;
pub mod derived;
pub mod hosts_secrets_regions;
pub mod kinds;
pub mod table;
pub mod touched;

pub use derived::{Counted, Derived, LayerRef};
pub use hosts_secrets_regions::{
    CertificateByAlone, CertificateIndexes, Certificates, Credentials, HostByHostname,
    HostByMachine, HostIndexes, Hosts, KeyByHash, KeyByOf, KeyIndexes, Keys, Region, Regions,
    Stores, Zones,
};
pub use kinds::{Accounts, Feeds, Held, Holding, Tables, Unreadable};
#[cfg(any(test, feature = "counted"))]
pub use table::cost_of;
pub use table::{
    Changed, Clash, ClashOf, Cost, Cursor, Entries, Has, Index, Indexes, Kind, NoIndexes, Paged,
    Pairs, Table, Untaken, Values,
};
pub use touched::{Placed, Rows, Touched, Written, Wrote};

/// The agreed state with what is worked out from it beside it.
///
/// It reads as the agreed state it holds, but for the kinds held as tables.
/// Every whole agreed state a node takes in (opened from its keep, installed
/// from a snapshot, sent by another node) is read by [`State::decode`], and
/// a node gives one out whole as [`State::encode`]'s bytes. [`State::rest`]
/// and [`State::into_rest`] give the rest alone, typed as the generated
/// state.
#[derive(Debug, Default)]
pub struct State {
    /// The agreed state without the kinds held as tables.
    agreed: proto::State,
    tables: Tables,
    /// Worked out from the tables, and kept with them.
    derived: Derived,
    touched: Touched,
}

/// A copy shares every part of the tables it did not change, and carries
/// nothing of what the writes to the original touched.
impl Clone for State {
    fn clone(&self) -> Self {
        Self {
            agreed: self.agreed.clone(),
            tables: self.tables.clone(),
            derived: self.derived.clone(),
            touched: Touched::default(),
        }
    }
}

impl State {
    /// A whole agreed state written out ([`State::encode`]), taken in: the
    /// kinds held as tables read into their tables by their field numbers,
    /// the rest by prost. Refused when the bytes do not read or a kind lists
    /// two rows of one key.
    pub fn decode(whole: &[u8]) -> Result<Self, Unreadable> {
        let agreed = <proto::State as prost::Message>::decode(whole)?;
        let mut touched = Touched::default();
        let tables = Tables::read(whole, &mut touched)?;
        Ok(Self {
            agreed,
            derived: tables.derived(),
            tables,
            touched,
        })
    }

    /// The agreed state but its kinds held as tables, which its Rust type
    /// has no field for: never the whole state ([`State::encode`] is).
    pub fn into_rest(self) -> proto::State {
        self.agreed
    }

    /// [`State::into_rest`], copied.
    pub fn rest(&self) -> proto::State {
        self.agreed.clone()
    }

    /// The agreed state written whole: the rest as prost writes it, with each
    /// kind held as a table at its place by field number, byte for byte as
    /// prost writes the agreed state with every field.
    pub fn encode(&self) -> Vec<u8> {
        self.tables.encoded(&self.agreed)
    }

    /// [`State::encode`], under prost's name, so that a call that would
    /// otherwise reach the bare agreed state through `Deref` writes it whole.
    pub fn encode_to_vec(&self) -> Vec<u8> {
        self.encode()
    }

    /// prost's other ways to write or read a message, which through `Deref`
    /// would reach the bare agreed state without its tables: shadowed here,
    /// written whole, and deprecated so that a caller does not build.
    #[deprecated(note = "write the state with State::encode")]
    pub fn encode_raw(&self, into: &mut impl prost::bytes::BufMut) {
        into.put_slice(&self.encode());
    }

    #[deprecated(note = "write the state with State::encode")]
    pub fn encode_length_delimited_to_vec(&self) -> Vec<u8> {
        let whole = self.encode();
        let mut into = Vec::with_capacity(whole.len() + 10);
        prost::encoding::encode_varint(whole.len() as u64, &mut into);
        into.extend_from_slice(&whole);
        into
    }

    #[deprecated(note = "write the state with State::encode")]
    pub fn encode_length_delimited(
        &self,
        into: &mut impl prost::bytes::BufMut,
    ) -> Result<(), prost::EncodeError> {
        #[allow(deprecated, reason = "the one way it is written")]
        into.put_slice(&self.encode_length_delimited_to_vec());
        Ok(())
    }

    #[deprecated(note = "take a state in whole with State::decode")]
    pub fn merge(&mut self, mut from: impl prost::bytes::Buf) -> Result<(), prost::DecodeError> {
        let mut whole = self.encode();
        whole.extend_from_slice(&from.copy_to_bytes(from.remaining()));
        self.merged(&whole)
    }

    #[deprecated(note = "take a state in whole with State::decode")]
    pub fn merge_length_delimited(
        &mut self,
        mut from: impl prost::bytes::Buf,
    ) -> Result<(), prost::DecodeError> {
        let length = prost::encoding::decode_varint(&mut from)? as usize;
        let mut whole = self.encode();
        whole.extend_from_slice(&from.copy_to_bytes(length.min(from.remaining())));
        self.merged(&whole)
    }

    /// Takes `whole` in, as prost's merge would have left the state.
    fn merged(&mut self, whole: &[u8]) -> Result<(), prost::DecodeError> {
        *self = match Self::decode(whole) {
            Ok(state) => state,
            Err(Unreadable::Bytes(error)) => return Err(error),
            Err(unread @ (Unreadable::Rows(_) | Unreadable::Wire { .. })) => {
                panic!("a merged state is not taken in: {unread}")
            }
        };
        Ok(())
    }

    #[deprecated(note = "make an empty state with State::default")]
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// How long [`State::encode`] is, without writing it.
    pub fn encoded_len(&self) -> usize {
        prost::Message::encoded_len(&self.agreed) + self.tables.encoded_len()
    }

    /// A kind held as a table.
    pub fn table<K: Held>(&self) -> &Table<K> {
        K::table(&self.tables)
    }

    /// What is worked out from the rows of several kinds.
    pub fn derived(&self) -> &Derived {
        &self.derived
    }

    /// What is derived once a write of `K` replaces `before` with `after`,
    /// worked out on a copy before the write is made, as a table works out a
    /// put before it changes anything: should feeding fail (a count taken
    /// from a value no row stood for panics), the rows, what is derived and
    /// what is touched are all left as they were.
    fn fed<K: Held>(&self, before: Option<&K::Row>, after: Option<&K::Row>) -> Derived {
        let mut derived = self.derived.clone();
        K::feed(&mut derived, before, after);
        derived
    }

    /// Puts `row` under its key, as [`Table`] says, and notes it touched.
    /// A kind with a unique index can be refused, and its change's code then
    /// refuses the change in its own words; a kind without one cannot.
    pub fn put<K: Held>(&mut self, row: K::Row) -> Result<Option<K::Row>, ClashOf<K>> {
        let key = K::key(&row);
        let derived = self.fed::<K>(K::table(&self.tables).held(&key), Some(&row));
        let (at, before) = K::table_mut(&mut self.tables).put(row.clone())?;
        self.derived = derived;
        self.touched.wrote::<K>(
            key,
            before.clone().map(|row| Placed { at, row }),
            Some(Placed { at, row }),
        );
        Ok(before)
    }

    /// Changes the row of `key` where it stands: `change` is run on a copy,
    /// and the copy is put back ([`State::put`]) only if it differs, so a
    /// row left as it was is not noted touched. Gives what `change` gave,
    /// or the put's refusal, with nothing changed; `None` when there is no
    /// row of `key`. `change` cannot reach the state, so nothing reads it
    /// while the row is half written. A `change` that alters the row's key
    /// panics, before anything is written. A row that is not equal to
    /// itself (a NaN in a double, as a usage or an overcommit can hold) is
    /// put back even when nothing changed.
    pub fn update<K: Held, T>(
        &mut self,
        key: &K::Key,
        change: impl FnOnce(&mut K::Row) -> T,
    ) -> Option<Result<T, ClashOf<K>>> {
        let held = self.table::<K>().get(key)?;
        let mut row = held.clone();
        let made = change(&mut row);
        if row == *held {
            return Some(Ok(made));
        }
        assert!(
            K::key(&row) == *key,
            "a row changed where it stands keeps its key"
        );
        Some(self.put::<K>(row).map(|_| made))
    }

    /// Takes the row of `key` out, as [`Table`] says, and notes it touched.
    pub fn delete<K: Held>(&mut self, key: &K::Key) -> Option<K::Row> {
        let derived = match K::table(&self.tables).held(key) {
            Some(held) => self.fed::<K>(Some(held), None),
            None => self.derived.clone(),
        };
        let (at, before) = K::table_mut(&mut self.tables).delete(key)?;
        self.derived = derived;
        self.touched.wrote::<K>(
            key.clone(),
            Some(Placed {
                at,
                row: before.clone(),
            }),
            None,
        );
        Some(before)
    }

    /// What the writes touched since the last take, or since the state was
    /// taken in whole.
    pub fn take_touched(&mut self) -> Touched {
        std::mem::take(&mut self.touched)
    }

    /// The pool's places as the state lists them, in the state's order.
    pub fn segments(&self) -> crate::apply::Segments<'_> {
        crate::apply::Segments::of(&self.agreed)
    }

    /// The agreed state, for the pool's own calls to write its places.
    pub(crate) fn agreed_mut(&mut self) -> &mut proto::State {
        &mut self.agreed
    }
}

impl State {
    /// The state `rest` with the pool's places `segments`, in their order:
    /// what `rest` lists of them itself is replaced.
    pub fn from_ordered(
        rest: proto::State,
        segments: impl IntoIterator<Item = proto::Segment>,
    ) -> Self {
        let mut agreed = rest;
        crate::apply::replace_all(&mut agreed, segments);
        Self::from(agreed)
    }
}

/// An agreed state given without its kinds held as tables (its Rust type
/// has no field for them): those tables are empty.
impl From<proto::State> for State {
    fn from(agreed: proto::State) -> Self {
        let mut touched = Touched::default();
        let tables = Tables::none(&mut touched);
        Self {
            agreed,
            derived: tables.derived(),
            tables,
            touched,
        }
    }
}
impl PartialEq for State {
    fn eq(&self, other: &Self) -> bool {
        self.agreed == other.agreed && self.tables == other.tables
    }
}

/// The same as an agreed state given without its kinds held as tables when
/// those are empty here too.
impl PartialEq<proto::State> for State {
    fn eq(&self, other: &proto::State) -> bool {
        self.tables == Tables::default() && self.agreed == *other
    }
}

impl Deref for State {
    type Target = proto::State;

    fn deref(&self) -> &proto::State {
        &self.agreed
    }
}

/// Writes every part of the agreed state but its segments, which are
/// written only by the pool's calls (`apply::pool`); the kinds held as tables
/// have no field here at all.
impl DerefMut for State {
    fn deref_mut(&mut self) -> &mut proto::State {
        &mut self.agreed
    }
}

#[cfg(test)]
pub(crate) mod tests;
