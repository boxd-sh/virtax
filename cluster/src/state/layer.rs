//! The state itself: the rest, its tables, what is derived from them and
//! what the writes touched, private to this module, so that a kind's own
//! module beside it reads and writes only through [`State`]'s calls.

use std::ops::{Deref, DerefMut};

use super::{
    ClashOf, Derived, Feeds, Held, Holding, Placed, Registered, Table, Tables, Taking, Touched,
    Unreadable, kinds,
};
use crate::proto;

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
        let mut tables = Tables::read(whole, &mut touched)?;
        if crate::rules::fifth(&agreed) {
            tables.stand_by_key(crate::rules::fifth::waits);
        }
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

    /// The fields of the kinds held as tables whose rows, or their order,
    /// differ from `other`'s: for tools that say where two states part.
    pub fn differing_tables(&self, other: &Self) -> Vec<&'static str> {
        self.tables.differing(&other.tables)
    }

    /// How many rows the kind held under `field` has; `None` when the field
    /// is not held as a table.
    pub fn rows_of(&self, field: &str) -> Option<usize> {
        self.tables.rows_of(field)
    }

    /// Puts the rows of the kind held under `field` again by its own writes,
    /// taking them in the order `order` gives by their places in the blob (a
    /// permutation of `0..rows`), for the tools that show an order decides
    /// nothing: whether its holding did (one whose writes do not decide its
    /// order does not), or `None` when the field is not held as a table.
    pub fn put_again(&mut self, field: &str, order: &[usize]) -> Option<bool> {
        kinds::put_again(self, field, order)
    }

    /// What is derived once a write of `K` replaces `before` with `after`,
    /// worked out on a copy before the write is made, as a table works out a
    /// put before it changes anything: should feeding fail (a count taken
    /// from a value no row stood for panics), the rows, what is derived and
    /// what is touched are all left as they were.
    fn fed<K: Feeds>(&self, before: Option<&K::Row>, after: Option<&K::Row>) -> Derived {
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
            key.clone(),
            before.clone().map(|row| Placed { at, row }),
            Some(Placed { at, row }),
        );
        if before.is_none() && crate::rules::fifth(self) {
            K::taken(self, &key, Taking::In);
        }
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
        if crate::rules::fifth(self) {
            K::taken(self, key, Taking::Out);
        }
        Some(before)
    }

    /// A write to a kind whose holding is not a [`Table`]: `row` under `key`
    /// (`None`: taken out), made by `write` on a copy of the holding, which
    /// answers the place of the row it wrote and the row it replaced, or
    /// `None` when it wrote nothing. What the write feeds is worked out
    /// first, from the row the holding has under `key`. Only a copy that
    /// answers it wrote takes the holding's place, with what it fed and its
    /// note in what is touched, as [`State::put`] notes a table's: a `write`
    /// that answers `None`, or panics, leaves the state as it was, whatever
    /// it did to its copy. A write that wrote elsewhere than at `key`
    /// panics before the state changes, so nothing is fed or noted under a
    /// key not written, as far as these checks reach. In every build: the
    /// row it answers it replaced is the row the holding had under `key`,
    /// and its copy holds `row` there. Only in a build with debug
    /// assertions, so in every test: its copy holds what the holding held
    /// under every other key, at the same places
    /// ([`Holding::alike_but_at`]), and the place it answers is where `row`
    /// stands in its copy, or where the row taken out stood
    /// ([`Holding::place`]). A release build lets through a write that also
    /// changes another key's row, or answers another place, and notes it
    /// under `key` alone.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the pool's places are its first holding")
    )]
    pub(crate) fn write<K: Registered>(
        &mut self,
        key: K::Key,
        row: Option<K::Row>,
        write: impl FnOnce(&mut K::Holding, Option<K::Row>) -> Option<(u64, Option<K::Row>)>,
    ) -> Option<K::Row> {
        let held = K::holding(&self.tables);
        let derived = self.fed::<K>(held.held(&key), row.as_ref());
        let mut holding = held.clone();
        let (at, before) = write(&mut holding, row.clone())?;
        assert!(
            before.as_ref() == held.held(&key) && holding.held(&key) == row.as_ref(),
            "a write replaces the row its holding had under its key with the row it was given there"
        );
        if cfg!(debug_assertions) {
            let place = match &row {
                Some(_) => holding.place(&key),
                None => held.place(&key),
            };
            assert!(
                place == Some(at) && holding.alike_but_at(held, &key),
                "a write changes its holding at its key alone and answers the place of its row"
            );
        }
        *K::holding_mut(&mut self.tables) = holding;
        self.derived = derived;
        self.touched.wrote::<K>(
            key,
            before.clone().map(|row| Placed { at, row }),
            row.map(|row| Placed { at, row }),
        );
        before
    }

    /// [`State::encode`] without the rows of the kinds held under the
    /// fields in `but`.
    pub(super) fn encode_but(&self, but: &[&str]) -> Vec<u8> {
        self.tables.encoded_but(&self.agreed, but)
    }

    /// The holding of kind `K`.
    pub(super) fn holding<K: Registered>(&self) -> &K::Holding {
        K::holding(&self.tables)
    }

    /// This state with holdings that `fill` puts in place of its own, and
    /// what is derived worked out again from every holding: for a store
    /// that keeps some kinds apart from the rest. What is touched is left
    /// as the state was taken in.
    pub(super) fn with_holdings<E>(
        mut self,
        fill: impl FnOnce(&mut Tables) -> Result<(), E>,
    ) -> Result<Self, E> {
        fill(&mut self.tables)?;
        self.derived = self.tables.derived();
        Ok(self)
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

    /// Every table in the order of its keys from now on, but the kinds
    /// whose order still waits for a carrier ([`crate::rules::fifth::WAITING`]):
    /// the raise to the fifth rules.
    pub(crate) fn stand_by_key(&mut self) {
        self.tables.stand_by_key(crate::rules::fifth::waits);
    }

    /// The agreed state, for the pool's own calls to write its places.
    pub(crate) fn agreed_mut(&mut self) -> &mut proto::State {
        &mut self.agreed
    }
}

/// Made from a rest, for tests and tools only (the crate's `from-rest`
/// feature, which only their dev-dependencies turn on): a program takes a
/// state in by [`State::decode`] alone.
#[cfg(any(test, feature = "from-rest"))]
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
/// has no field for them): those tables are empty. For tests and tools
/// only (the crate's `from-rest` feature): a program takes a state in by
/// [`State::decode`], so it never makes one from another's rest. In a
/// test of another crate, turn `from-rest` on through that crate's
/// dev-dependency on this one (`features = ["from-rest"]`), as control,
/// the worker, ingress and the command line do.
#[cfg(any(test, feature = "from-rest"))]
impl From<proto::State> for State {
    fn from(agreed: proto::State) -> Self {
        let mut touched = Touched::default();
        let mut tables = Tables::none(&mut touched);
        if crate::rules::fifth(&agreed) {
            tables.stand_by_key(crate::rules::fifth::waits);
        }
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

/// Reached by the state's own tests alone.
#[cfg(test)]
impl State {
    pub(super) fn test_tables(&self, _: &super::tests::Only) -> &Tables {
        &self.tables
    }

    pub(super) fn test_derived_mut(&mut self, _: &super::tests::Only) -> &mut Derived {
        &mut self.derived
    }
}
