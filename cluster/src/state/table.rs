//! A kind of thing in the agreed state held as rows by key, with the indexes
//! it declares, in maps that share every part a copy did not change.

use std::fmt::Debug;
use std::ops::RangeBounds;
use std::sync::Arc;

use rpds::{RedBlackTreeMapSync, RedBlackTreeSetSync};

/// What the agreed state holds under one of its fields as rows: the field,
/// its rows and what keys them. Every [`Kind`] is one. A kind whose rows are
/// keyed by their place in a list is one without being a [`Kind`]: it has no
/// key to work out from a row, and a holding that is not a [`Table`] holds
/// it.
pub trait Field: Sized + 'static {
    /// The kind's field of the agreed state.
    const FIELD: &'static str;
    type Key: Ord + Clone + Debug + Send + Sync + 'static;
    type Row: prost::Message + Default + Clone + PartialEq + Debug + Send + Sync + 'static;
}

/// A kind of thing in the agreed state, held as a [`Table`] of rows by key.
///
/// Blob order, for the agreed state written whole as it is today: every row
/// has a number, given at its first put, one more than any number given in
/// its table before. A put of a key already held keeps its row's number, so
/// the row stays where it is. A delete takes the row and its number out, and
/// what follows keeps its order with no gap written. A delete then a put of
/// the same key gives a new number, so the row goes last. The rows are
/// written in number order; a state taken in whole numbers its rows in list
/// order. Numbers are never kept.
pub trait Kind: Field {
    type Indexes: Indexes<Self>;

    fn key(row: &Self::Row) -> Self::Key;

    /// Whether `row` has a key at all: a kind whose rows can lack what makes
    /// their key (a member without its node) says so, and a state listing
    /// such a row is not taken in.
    fn keyed(row: &Self::Row) -> bool {
        let _ = row;
        true
    }

    /// The rows a whole agreed state lists, as the kind takes them in when
    /// a state is loaded or installed: as they are, unless the kind's rows
    /// are worked out from the list (a protobuf map's entries, the last of a
    /// key kept; rows numbered by their place in a group).
    fn taken_in(rows: Vec<Self::Row>) -> Vec<Self::Row> {
        rows
    }
}

/// One index a kind declares: the values a row is found under. Derived and
/// never kept: see "How to add an index" in [`crate::state`], and declare one
/// with [`index!`](crate::index).
pub trait Index<K: Kind>: 'static {
    const NAME: &'static str;
    /// Whether at most one row may hold a value; a clash is found with
    /// [`Table::clashes`] at the change that would make it.
    const UNIQUE: bool;
    type Value: Ord + Clone + Debug + Send + Sync + 'static;

    /// The values `row` is found under: none (the row is not in this index),
    /// one, or several. Anything that iterates, so that a put builds nothing
    /// for it: an `Option` for one or none, an iterator for several. Given
    /// one row it gives the same values every time.
    fn values(row: &K::Row) -> impl IntoIterator<Item = Self::Value>;
}

/// The indexes a kind declares, kept with its rows in the same put and
/// delete.
pub trait Indexes<K: Kind>: Default + Clone + PartialEq + Debug + Send + Sync {
    /// What a put that would make two rows hold one value of a unique index
    /// is refused with: `Infallible` for a kind without one, so that its
    /// puts cannot fail, and something the change's code has to answer for
    /// a kind with one.
    type Clash: Debug + Into<Clash<K::Key>>;

    /// Refuses `row` under `key` if another row holds one of its values
    /// under a unique index.
    fn clash(&self, key: &K::Key, row: &K::Row) -> Result<(), Self::Clash>;

    /// Moves `key` from the values of `before` to those of `after` in every
    /// index: each index's values of both rows are worked out before any
    /// entry changes, so a declaration that panics changes nothing.
    fn write(&mut self, key: &K::Key, before: Option<&K::Row>, after: Option<&K::Row>);

    /// The indexes of every row `rows` gives with its key, in blob order, as
    /// a whole kind is taken in: the same entries as a put of each row in
    /// that order makes, each index gathered whole and made once. Refused,
    /// with the key of the row refused, where that put would be: at the
    /// first row in blob order that holds a value of a unique index an
    /// earlier row holds.
    fn of<'r, I: Iterator<Item = (&'r K::Key, &'r K::Row)>>(
        rows: impl Fn() -> I,
    ) -> Result<Self, (K::Key, Self::Clash)>
    where
        K::Key: 'r,
        K::Row: 'r,
    {
        let mut indexes = Self::default();
        for (key, row) in rows() {
            indexes
                .clash(key, row)
                .map_err(|clash| (key.clone(), clash))?;
            indexes.write(key, None, Some(row));
        }
        Ok(indexes)
    }
}

/// What a put of a row of kind `K` is refused with.
pub type ClashOf<K> = <<K as Kind>::Indexes as Indexes<K>>::Clash;

/// A kind that declares no index.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NoIndexes;

impl<K: Kind> Indexes<K> for NoIndexes {
    type Clash = std::convert::Infallible;

    fn clash(&self, _: &K::Key, _: &K::Row) -> Result<(), Self::Clash> {
        Ok(())
    }

    fn write(&mut self, _: &K::Key, _: Option<&K::Row>, _: Option<&K::Row>) {}
}

/// One row's values under one index, worked out before a write: held in
/// place for one value, as most rows have one or none.
pub type Values<V> = smallvec::SmallVec<[V; 1]>;

/// The values of `values` that `other` does not hold, in their order: by a
/// look through `other` while it is short, by a set of it once it is long,
/// so that two long lists are told apart in n log n, not n².
fn only_in<'v, V: Ord>(values: &'v [V], other: &'v [V]) -> Vec<&'v V> {
    const SHORT: usize = 8;
    if other.len() <= SHORT {
        return values
            .iter()
            .filter(|value| !other.contains(value))
            .collect();
    }
    let other: std::collections::BTreeSet<&V> = other.iter().collect();
    values
        .iter()
        .filter(|value| !other.contains(value))
        .collect()
}

/// A row that would hold a value of a unique index another row holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clash<Key> {
    pub index: &'static str,
    /// The key of the row that holds it.
    pub holder: Key,
}

impl<Key> From<std::convert::Infallible> for Clash<Key> {
    fn from(never: std::convert::Infallible) -> Self {
        match never {}
    }
}

/// The rows of a kind by one index's values.
pub struct Entries<K: Kind, I: Index<K>> {
    by: RedBlackTreeMapSync<I::Value, RedBlackTreeSetSync<K::Key>>,
}

impl<K: Kind, I: Index<K>> Entries<K, I> {
    /// The values `row` is found under, worked out whole.
    pub fn values(row: Option<&K::Row>) -> Values<I::Value> {
        row.map(|row| I::values(row).into_iter().collect())
            .unwrap_or_default()
    }

    /// Moves `key` from the values `gone` to the values `made`: a value in
    /// both keeps its entry as it is, so a row whose values barely change
    /// (a chain one layer longer) writes only the values that did.
    pub fn write(&mut self, key: &K::Key, gone: Values<I::Value>, made: Values<I::Value>) {
        for value in only_in(&gone, &made) {
            if let Some(keys) = self.by.get(value) {
                let mut keys = keys.clone();
                keys.remove_mut(key);
                match keys.is_empty() {
                    true => self.by.remove_mut(value),
                    false => {
                        self.by.insert_mut(value.clone(), keys);
                        true
                    }
                };
            }
        }
        for value in only_in(&made, &gone) {
            let mut keys = self
                .by
                .get(value)
                .cloned()
                .unwrap_or_else(RedBlackTreeSetSync::new_sync);
            keys.insert_mut(key.clone());
            self.by.insert_mut(value.clone(), keys);
        }
    }

    fn keys(&self, values: impl RangeBounds<I::Value>) -> impl Iterator<Item = &K::Key> {
        self.by.range(values).flat_map(|(_, keys)| keys.iter())
    }

    /// Every value and the keys under it, for the tests that hold the index
    /// against a scan.
    #[cfg(test)]
    pub(crate) fn all(&self) -> Vec<(I::Value, Vec<K::Key>)> {
        self.by
            .iter()
            .map(|(value, keys)| (value.clone(), keys.iter().cloned().collect()))
            .collect()
    }

    /// The key of a row other than `key`'s that holds a value `row` has.
    pub fn holder(&self, key: &K::Key, row: &K::Row) -> Option<&K::Key> {
        I::values(row)
            .into_iter()
            .find_map(|value| self.holding(&value).find(|held| *held != key))
    }

    /// The entries of every row `rows` gives with its key, gathered whole in
    /// a plain map and made shared once: the same entries as a write of
    /// each row.
    pub fn of<'r>(rows: impl Iterator<Item = (&'r K::Key, &'r K::Row)>) -> Self
    where
        K::Key: 'r,
        K::Row: 'r,
    {
        let mut gathered: std::collections::BTreeMap<I::Value, Vec<K::Key>> =
            std::collections::BTreeMap::new();
        for (key, row) in rows {
            for value in I::values(row) {
                gathered.entry(value).or_default().push(key.clone());
            }
        }
        let mut by = RedBlackTreeMapSync::new_sync();
        for (value, keys) in gathered {
            let mut held = RedBlackTreeSetSync::new_sync();
            for key in keys {
                held.insert_mut(key);
            }
            by.insert_mut(value, held);
        }
        Self { by }
    }

    /// For a unique index: the first of `rows`, in their order, whose put
    /// one after another would clash, with its place among them, its key and
    /// the clash; none when no put would.
    pub fn first_clash<'r>(
        rows: impl Iterator<Item = (&'r K::Key, &'r K::Row)>,
    ) -> Option<(usize, K::Key, Clash<K::Key>)>
    where
        K::Key: 'r,
        K::Row: 'r,
    {
        if !I::UNIQUE {
            return None;
        }
        let mut held: std::collections::BTreeMap<I::Value, &K::Key> =
            std::collections::BTreeMap::new();
        for (at, (key, row)) in rows.enumerate() {
            let values: Values<I::Value> = I::values(row).into_iter().collect();
            let holder = values
                .iter()
                .find_map(|value| held.get(value).filter(|holder| **holder != key));
            if let Some(holder) = holder {
                let clash = Clash {
                    index: I::NAME,
                    holder: (*holder).clone(),
                };
                return Some((at, key.clone(), clash));
            }
            for value in values {
                held.entry(value).or_insert(key);
            }
        }
        None
    }

    /// For a unique index: the clash `row` under `key` would make.
    pub fn clash(&self, key: &K::Key, row: &K::Row) -> Result<(), Clash<K::Key>> {
        if !I::UNIQUE {
            return Ok(());
        }
        match self.holder(key, row) {
            Some(holder) => Err(Clash {
                index: I::NAME,
                holder: holder.clone(),
            }),
            None => Ok(()),
        }
    }

    /// How many rows hold `value`: kept with the keys, not counted.
    pub fn count(&self, value: &I::Value) -> u64 {
        self.by.get(value).map_or(0, |keys| keys.size() as u64)
    }

    /// Every value and key in value-then-key order, from the start or after
    /// `cursor`.
    fn after(
        &self,
        cursor: Option<Cursor<K, I>>,
    ) -> impl Iterator<Item = (&I::Value, &K::Key)> + '_ {
        use std::ops::Bound::{Excluded, Included, Unbounded};
        let start = cursor
            .as_ref()
            .map_or(Unbounded, |cursor| Included(cursor.value.clone()));
        self.by
            .range((start, Unbounded))
            .flat_map(move |(held, keys)| {
                let from = match &cursor {
                    Some(cursor) if *held == cursor.value => Excluded(cursor.key.clone()),
                    _ => Unbounded,
                };
                keys.range::<K::Key, _>((from, Unbounded))
                    .map(move |key| (held, key))
            })
    }

    /// The keys holding `value`.
    pub fn holding(&self, value: &I::Value) -> impl Iterator<Item = &K::Key> {
        self.by.get(value).into_iter().flat_map(|keys| keys.iter())
    }
}

impl<K: Kind, I: Index<K>> Default for Entries<K, I> {
    fn default() -> Self {
        Self {
            by: RedBlackTreeMapSync::new_sync(),
        }
    }
}

impl<K: Kind, I: Index<K>> Clone for Entries<K, I> {
    fn clone(&self) -> Self {
        Self {
            by: self.by.clone(),
        }
    }
}

impl<K: Kind, I: Index<K>> PartialEq for Entries<K, I> {
    fn eq(&self, other: &Self) -> bool {
        self.by == other.by
    }
}

impl<K: Kind, I: Index<K>> Debug for Entries<K, I> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.by.iter()).finish()
    }
}

/// A place in index `I`'s order of a kind's rows: the value and key of the
/// last row a page gave, where the next page starts.
pub struct Cursor<K: Kind, I: Index<K>> {
    pub value: I::Value,
    pub key: K::Key,
}

impl<K: Kind, I: Index<K>> Clone for Cursor<K, I> {
    fn clone(&self) -> Self {
        Self {
            value: self.value.clone(),
            key: self.key.clone(),
        }
    }
}

impl<K: Kind, I: Index<K>> PartialEq for Cursor<K, I> {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value && self.key == other.key
    }
}

impl<K: Kind, I: Index<K>> Debug for Cursor<K, I> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Cursor")
            .field(&self.value)
            .field(&self.key)
            .finish()
    }
}

/// A row a page gave, with the value it stands under in the page's index.
pub struct Paged<'a, K: Kind, I: Index<K>> {
    pub value: &'a I::Value,
    pub key: &'a K::Key,
    pub row: &'a K::Row,
}

impl<K: Kind, I: Index<K>> Paged<'_, K, I> {
    /// Where the page after this row starts.
    pub fn cursor(&self) -> Cursor<K, I> {
        Cursor {
            value: self.value.clone(),
            key: self.key.clone(),
        }
    }
}

/// The indexes of a kind that hold the entries of index `I`.
pub trait Has<K: Kind, I: Index<K>> {
    fn entries(&self) -> &Entries<K, I>;
}

#[cfg(any(test, feature = "counted"))]
thread_local! {
    static COUNTING: std::cell::Cell<Option<Cost>> = const { std::cell::Cell::new(None) };
}

/// What `call` read and wrote of any table on this thread, and nothing else:
/// not what came before it, nor what other threads did meanwhile, through
/// copies or not. For the tests that hold a read or a change to what it
/// touches, e.g. `assert!(cost_of(|| list()).fits(20, 0))`. A lazy
/// iterator the call returns and that is read after it is not counted:
/// read it out inside the call.
#[cfg(any(test, feature = "counted"))]
pub fn cost_of(call: impl FnOnce()) -> Cost {
    let outer = COUNTING.replace(Some(Cost::default()));
    call();
    let inner = COUNTING.get().unwrap_or_default();
    COUNTING.set(outer.map(|outer| Cost {
        read: outer.read + inner.read,
        written: outer.written + inner.written,
        walks: outer.walks + inner.walks,
    }));
    inner
}

/// Counts reads, writes and walks for the call under [`cost_of`], if any.
#[cfg(any(test, feature = "counted"))]
pub(super) fn tally(read: u64, written: u64, walks: u64) {
    COUNTING.with(|counting| {
        if let Some(cost) = counting.get() {
            counting.set(Some(Cost {
                read: cost.read + read,
                written: cost.written + written,
                walks: cost.walks + walks,
            }));
        }
    });
}

#[cfg(not(any(test, feature = "counted")))]
pub(super) fn tally(_: u64, _: u64, _: u64) {}

/// `call`, counted as nothing under [`cost_of`]: taking a state in (its
/// tables and what is derived from them) is not a read or a walk of the
/// change it is taken in for.
#[cfg(any(test, feature = "counted"))]
pub(super) fn untallied<T>(call: impl FnOnce() -> T) -> T {
    let outer = COUNTING.replace(None);
    let _counting_again = std::mem::DropGuard::new(outer, |outer| COUNTING.set(outer));
    call()
}

#[cfg(not(any(test, feature = "counted")))]
pub(super) fn untallied<T>(call: impl FnOnce() -> T) -> T {
    call()
}

/// What a table's reads and writes came to, as test builds and the
/// `counted` feature count them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cost {
    pub read: u64,
    pub written: u64,
    pub walks: u64,
}

impl Cost {
    /// Whether it read and wrote at most `rows` rows and walked a whole kind
    /// at most `walks` times.
    pub fn fits(&self, rows: u64, walks: u64) -> bool {
        self.read + self.written <= rows && self.walks <= walks
    }
}

/// A row new or not the same, with the row of its key before if there was
/// one.
pub type Changed<'a, K> = (
    &'a <K as Field>::Key,
    Option<&'a <K as Field>::Row>,
    &'a <K as Field>::Row,
);

/// What differs between two tables of a kind, as [`Table::paired`] finds it.
pub struct Pairs<'a, K: Kind> {
    /// Each row new or not the same, in key order.
    pub changed: Vec<Changed<'a, K>>,
    /// Each row whose key is gone, in key order.
    pub gone: Vec<(&'a K::Key, &'a K::Row)>,
}

/// A kind's rows by key, in blob order, with the indexes it declares. Each
/// row is held once and shared by both maps, so that a walk in blob order
/// reads the rows where they lie, without looking each key up again. From
/// the fifth rules a table stands in key order ([`Order::Keys`]): its rows
/// have no place, and every walk of the whole kind goes by key.
pub struct Table<K: Kind> {
    rows: RedBlackTreeMapSync<K::Key, (u64, Arc<K::Row>)>,
    order: RedBlackTreeMapSync<u64, Arc<K::Row>>,
    next: u64,
    indexes: K::Indexes,
    stands: Order,
}

/// The order a table's rows stand in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Order {
    /// The order they were first put in: below the fifth rules.
    #[default]
    Put,
    /// The order of their keys: from the fifth rules.
    Keys,
}

impl<K: Kind> Default for Table<K> {
    fn default() -> Self {
        Self {
            rows: RedBlackTreeMapSync::new_sync(),
            order: RedBlackTreeMapSync::new_sync(),
            next: 0,
            indexes: K::Indexes::default(),
            stands: Order::Put,
        }
    }
}

impl<K: Kind> Clone for Table<K> {
    fn clone(&self) -> Self {
        Self {
            rows: self.rows.clone(),
            order: self.order.clone(),
            next: self.next,
            indexes: self.indexes.clone(),
            stands: self.stands,
        }
    }
}

/// Two tables are the same when they hold the same rows in the same order,
/// whatever numbers they gave them.
impl<K: Kind> PartialEq for Table<K> {
    fn eq(&self, other: &Self) -> bool {
        self.tallied(0, 0, 1);
        other.tallied(0, 0, 1);
        self.rows.size() == other.rows.size() && self.ordered().eq(other.ordered())
    }
}

impl<K: Kind> Debug for Table<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.tallied(0, 0, 1);
        f.debug_list().entries(self.ordered()).finish()
    }
}

/// Why a kind's rows listed in a whole agreed state cannot be held as its
/// table.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Untaken {
    #[error("{field}: a row without a key")]
    NoKey { field: &'static str },
    #[error("{field}: two rows of key {key}: the kind's key is not what tells its things apart")]
    SameKey { field: &'static str, key: String },
    #[error(
        "{field}: the row of key {key} holds a value of the unique index {index} that the row of key {holder} holds"
    )]
    Clash {
        field: &'static str,
        key: String,
        index: &'static str,
        holder: String,
    },
}

impl<K: Kind> Table<K> {
    /// The table of `rows`, in their order, refused at the first row whose
    /// put one after another would be: one without its key, one of a key
    /// listed before, or one that clashes under a unique index. The rows
    /// are put first and every index is then made in one go, so that taking
    /// a kind in costs no copy of what is shared, row by row.
    pub(crate) fn of(rows: Vec<K::Row>) -> Result<Self, Untaken> {
        let mut table = Self::default();
        let mut stopped = None;
        let mut keys = Vec::with_capacity(rows.len());
        for row in rows {
            if !K::keyed(&row) {
                stopped = Some(Untaken::NoKey { field: K::FIELD });
                break;
            }
            let key = K::key(&row);
            if table.rows.contains_key(&key) {
                stopped = Some(Untaken::SameKey {
                    field: K::FIELD,
                    key: format!("{key:?}"),
                });
                break;
            }
            let number = table.next;
            table.next += 1;
            let row = Arc::new(row);
            table.order.insert_mut(number, Arc::clone(&row));
            table.rows.insert_mut(key.clone(), (number, row));
            keys.push(key);
        }
        let rows = || {
            keys.iter()
                .filter_map(|key| table.rows.get(key).map(|(_, row)| (key, &**row)))
        };
        match K::Indexes::of(rows) {
            Err((key, clash)) => {
                let Clash { index, holder } = clash.into();
                Err(Untaken::Clash {
                    field: K::FIELD,
                    key: format!("{key:?}"),
                    index,
                    holder: format!("{holder:?}"),
                })
            }
            Ok(indexes) => match stopped {
                Some(untaken) => Err(untaken),
                None => {
                    table.indexes = indexes;
                    Ok(table)
                }
            },
        }
    }

    /// The rows in blob order, given out whole.
    #[cfg(test)]
    pub(crate) fn into_rows(self) -> Vec<K::Row> {
        self.ordered().cloned().collect()
    }

    /// The rows in blob order, for the encoder: a walk of the whole kind.
    pub(super) fn ordered_rows(&self) -> impl Iterator<Item = &K::Row> {
        self.tallied(0, 0, 1);
        self.ordered()
    }

    /// The one walk of the rows in the order they stand, which every other
    /// walk of the whole kind (in_order, the encoder, equality, Debug) goes
    /// through: by place, or by key from the fifth rules.
    fn ordered(&self) -> impl DoubleEndedIterator<Item = &K::Row> {
        let (by_key, by_place) = match self.stands {
            Order::Keys => (Some(self.rows.values()), None),
            Order::Put => (None, Some(self.order.values())),
        };
        by_key
            .into_iter()
            .flatten()
            .map(|(_, row)| &**row)
            .chain(by_place.into_iter().flatten().map(|row| &**row))
    }

    /// The order the rows stand in.
    pub fn stands(&self) -> Order {
        self.stands
    }

    /// The rows from now on in the order of their keys, for good: what the
    /// raise to the fifth rules does to every table, and what a state taken
    /// in at the fifth rules is given. Their places are dropped.
    pub(crate) fn stand_by_key(&mut self) {
        self.stands = Order::Keys;
        self.order = RedBlackTreeMapSync::new_sync();
        self.next = 0;
    }

    fn tallied(&self, read: u64, written: u64, walks: u64) {
        tally(read, written, walks);
    }

    pub fn get(&self, key: &K::Key) -> Option<&K::Row> {
        self.tallied(1, 0, 0);
        self.rows.get(key).map(|(_, row)| &**row)
    }

    pub fn len(&self) -> usize {
        self.rows.size()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The rows whose keys are in `keys`, in key order: a start key and a
    /// limit (`take`) page through them.
    pub fn scan(&self, keys: impl RangeBounds<K::Key>) -> impl Iterator<Item = &K::Row> {
        self.rows.range(keys).map(|(_, (_, row))| {
            self.tallied(1, 0, 0);
            &**row
        })
    }

    /// The rows found under index `I`'s values in `values`, in the order of
    /// the values and then of the keys.
    pub fn by<I: Index<K>>(
        &self,
        values: impl RangeBounds<I::Value>,
    ) -> impl Iterator<Item = &K::Row>
    where
        K::Indexes: Has<K, I>,
    {
        self.indexes
            .entries()
            .keys(values)
            .filter_map(|key| self.get(key))
    }

    /// Index `I`'s entries as they are held, for the tests.
    #[cfg(test)]
    pub(crate) fn entries<I: Index<K>>(&self) -> Vec<(I::Value, Vec<K::Key>)>
    where
        K::Indexes: Has<K, I>,
    {
        self.indexes.entries().all()
    }

    /// The rows found under index `I`'s values in `values`, in blob order:
    /// for a reader that takes the first of several, as a walk of the list
    /// would have.
    pub fn by_in_order<I: Index<K>>(
        &self,
        values: impl RangeBounds<I::Value>,
    ) -> impl DoubleEndedIterator<Item = &K::Row>
    where
        K::Indexes: Has<K, I>,
    {
        self.by_place(self.indexes.entries().keys(values))
    }

    /// The rows of `keys` in blob order, each once: a key with no row gives
    /// none. Reads those rows alone, one read each key, for a reader that
    /// walks a few rows in the order a walk of the list would have.
    pub fn in_order_of<'k>(
        &self,
        keys: impl IntoIterator<Item = &'k K::Key>,
    ) -> impl DoubleEndedIterator<Item = &K::Row> {
        self.by_place(keys)
    }

    /// The rows of `keys` sorted by their places in blob order, each once:
    /// the one order [`Table::in_order_of`] and [`Table::by_in_order`] give.
    fn by_place<'k>(
        &self,
        keys: impl IntoIterator<Item = &'k K::Key>,
    ) -> impl DoubleEndedIterator<Item = &K::Row> {
        let mut found: Vec<(u64, &K::Key, &K::Row)> = keys
            .into_iter()
            .filter_map(|key| {
                self.tallied(1, 0, 0);
                self.rows
                    .get_key_value(key)
                    .map(|(key, (number, row))| (*number, key, &**row))
            })
            .collect();
        match self.stands {
            Order::Put => found.sort_by_key(|(number, _, _)| *number),
            Order::Keys => found.sort_by_key(|(_, key, _)| *key),
        }
        found.dedup_by(|(_, one, _), (_, other, _)| one == other);
        found.into_iter().map(|(_, _, row)| row)
    }

    /// How many rows hold `value` of index `I`.
    pub fn count<I: Index<K>>(&self, value: &I::Value) -> u64
    where
        K::Indexes: Has<K, I>,
    {
        self.tallied(1, 0, 0);
        self.indexes.entries().count(value)
    }

    /// The rows holding exactly `value` of index `I`, in key order.
    pub fn on<I: Index<K>>(&self, value: &I::Value) -> impl Iterator<Item = &K::Row>
    where
        K::Indexes: Has<K, I>,
    {
        self.indexes
            .entries()
            .holding(value)
            .filter_map(|key| self.get(key))
    }

    /// The rows from `value` of index `I` on, in value-then-key order: a
    /// prefix of a composite value is `from` its first value `take_while`
    /// the prefix holds.
    pub fn from<I: Index<K>>(&self, value: I::Value) -> impl Iterator<Item = &K::Row>
    where
        K::Indexes: Has<K, I>,
    {
        self.indexes
            .entries()
            .keys(value..)
            .filter_map(|key| self.get(key))
    }

    /// Index `I`'s rows in value-then-key order, from the first or after
    /// `cursor` (the [`Paged::cursor`] of the last row of the page before):
    /// take a page's worth. The cursor is a place in that order, not a row:
    /// if its row changed value or went away since, the page still starts
    /// right after where it stood, so a row that did not change since the
    /// page before is neither skipped nor given again; one that changed is
    /// given where it now stands, which can be before the cursor (then not
    /// again) or after it (then again). A row under several values comes
    /// once for each.
    pub fn page<I: Index<K>>(
        &self,
        cursor: Option<&Cursor<K, I>>,
    ) -> impl Iterator<Item = Paged<'_, K, I>> + '_
    where
        K::Indexes: Has<K, I>,
    {
        self.indexes
            .entries()
            .after(cursor.cloned())
            .filter_map(|(value, key)| self.get(key).map(|row| Paged { value, key, row }))
    }

    /// The row other than `key`'s that already holds a value `row` would
    /// hold under the unique index `I`, if any.
    pub fn clashes<I: Index<K>>(&self, key: &K::Key, row: &K::Row) -> Option<&K::Row>
    where
        K::Indexes: Has<K, I>,
    {
        let holder = self.indexes.entries().holder(key, row)?;
        self.get(holder)
    }

    /// Every row in blob order, from either end: a walk of the whole kind,
    /// which a change is never to need once its reads go through keys and
    /// indexes.
    pub fn in_order(&self) -> impl DoubleEndedIterator<Item = &K::Row> {
        self.tallied(0, 0, 1);
        self.ordered()
    }

    /// What differs from `before` to `after`: both walked side by side in
    /// key order, a row that is the very row in both (a version shares every
    /// row it did not write) passed over unread, and any other row of a key
    /// in both compared whole. Two versions of one table compare only the
    /// rows written between them; two unrelated tables compare every row of
    /// a key they share.
    pub fn paired<'a>(before: &'a Self, after: &'a Self) -> Pairs<'a, K> {
        use std::cmp::Ordering::{Equal, Greater, Less};
        before.tallied(0, 0, 1);
        after.tallied(0, 0, 1);
        let mut pairs = Pairs {
            changed: Vec::new(),
            gone: Vec::new(),
        };
        let mut was = before.rows.iter().peekable();
        let mut now = after.rows.iter().peekable();
        loop {
            match (was.peek().copied(), now.peek().copied()) {
                (None, None) => break,
                (Some((key, (_, row))), None) => {
                    pairs.gone.push((key, row.as_ref()));
                    was.next();
                }
                (None, Some((key, (_, row)))) => {
                    pairs.changed.push((key, None, row.as_ref()));
                    now.next();
                }
                (Some((old_key, (_, old))), Some((key, (_, new)))) => match old_key.cmp(key) {
                    Less => {
                        pairs.gone.push((old_key, old.as_ref()));
                        was.next();
                    }
                    Greater => {
                        pairs.changed.push((key, None, new.as_ref()));
                        now.next();
                    }
                    Equal => {
                        was.next();
                        now.next();
                        if !Arc::ptr_eq(old, new) {
                            before.tallied(1, 0, 0);
                            if old != new {
                                pairs.changed.push((key, Some(old.as_ref()), new.as_ref()));
                            }
                        }
                    }
                },
            }
        }
        pairs
    }

    /// Puts `row` under its key: one already held keeps its place in blob
    /// order, a new one goes last. Answers the row's place and the row it
    /// replaced; refused, with nothing changed, when another row holds one
    /// of its values under a unique index. Everything the kind declares (the
    /// key, the clash, every index's values) is worked out before anything
    /// changes.
    pub(crate) fn put(&mut self, row: K::Row) -> Result<(u64, Option<K::Row>), ClashOf<K>> {
        self.tallied(0, 1, 0);
        let key = K::key(&row);
        self.indexes.clash(&key, &row)?;
        let held = self.rows.get(&key).cloned();
        self.indexes
            .write(&key, held.as_ref().map(|(_, before)| &**before), Some(&row));
        let number = match (&held, self.stands) {
            (_, Order::Keys) => 0,
            (Some((number, _)), Order::Put) => *number,
            (None, Order::Put) => {
                let number = self.next;
                self.next += 1;
                number
            }
        };
        let row = Arc::new(row);
        if self.stands == Order::Put {
            self.order.insert_mut(number, Arc::clone(&row));
        }
        self.rows.insert_mut(key, (number, row));
        Ok((number, held.map(|(_, before)| Arc::unwrap_or_clone(before))))
    }

    /// The row of `key`, uncounted: for the state's write of it, which
    /// works out what that write feeds before it is made and is counted
    /// itself.
    pub(super) fn held(&self, key: &K::Key) -> Option<&K::Row> {
        self.rows.get(key).map(|(_, row)| &**row)
    }

    /// The number of the place in blob order of `key`'s row, uncounted.
    pub(super) fn place(&self, key: &K::Key) -> Option<u64> {
        self.rows.get(key).map(|(number, _)| *number)
    }

    /// Whether `self` holds `other`'s rows under every key but `key`, at
    /// the same places, both walked side by side and a row that is the very
    /// row in both passed over unread; uncounted.
    pub(super) fn alike_but_at(&self, other: &Self, key: &K::Key) -> bool {
        let numbers = [self.place(key), other.place(key)];
        let same = |one: &Arc<K::Row>, two: &Arc<K::Row>| Arc::ptr_eq(one, two) || one == two;
        alike(self.keyed_but(key), other.keyed_but(key), |one, two| {
            one.0 == two.0 && one.1 == two.1 && same(one.2, two.2)
        }) && alike(
            self.ordered_but(numbers),
            other.ordered_but(numbers),
            |one, two| one.0 == two.0 && same(one.1, two.1),
        )
    }

    fn keyed_but<'t>(
        &'t self,
        key: &'t K::Key,
    ) -> impl Iterator<Item = (&'t K::Key, u64, &'t Arc<K::Row>)> + 't {
        self.rows
            .iter()
            .filter(move |(held, _)| *held != key)
            .map(|(held, (number, row))| (held, *number, row))
    }

    fn ordered_but(
        &self,
        numbers: [Option<u64>; 2],
    ) -> impl Iterator<Item = (u64, &Arc<K::Row>)> + '_ {
        self.order
            .iter()
            .filter(move |(number, _)| !numbers.contains(&Some(**number)))
            .map(|(number, row)| (*number, row))
    }

    /// Takes the row of `key` out, with its place in blob order, and answers
    /// both.
    pub(crate) fn delete(&mut self, key: &K::Key) -> Option<(u64, K::Row)> {
        self.tallied(0, 1, 0);
        let (number, row) = self.rows.get(key).cloned()?;
        self.indexes.write(key, Some(&*row), None);
        self.rows.remove_mut(key);
        if self.stands == Order::Put {
            self.order.remove_mut(&number);
        }
        Some((number, Arc::unwrap_or_clone(row)))
    }

    /// The same rows in maps made anew: every entry rebuilt, each row's
    /// allocation shared, for the test that holds [`Table::paired`] to the
    /// row's allocation rather than to where a map keeps it.
    #[cfg(test)]
    pub(crate) fn rebuilt(&self) -> Self {
        let mut rows = RedBlackTreeMapSync::new_sync();
        for (key, (number, row)) in self.rows.iter() {
            rows.insert_mut(key.clone(), (*number, Arc::clone(row)));
        }
        let mut order = RedBlackTreeMapSync::new_sync();
        for (number, row) in self.order.iter() {
            order.insert_mut(*number, Arc::clone(row));
        }
        Self {
            rows,
            order,
            next: self.next,
            indexes: self.indexes.clone(),
            stands: self.stands,
        }
    }

    /// The rows in blob order with the number of each one's place, for the
    /// tests that follow a table by what its writes touched.
    #[cfg(test)]
    pub(crate) fn placed(&self) -> impl Iterator<Item = (u64, &K::Row)> {
        self.order.iter().map(|(number, row)| (*number, &**row))
    }
}

/// Whether two walks give items alike, one by one, and end together.
fn alike<T>(
    mut one: impl Iterator<Item = T>,
    mut two: impl Iterator<Item = T>,
    same: impl Fn(&T, &T) -> bool,
) -> bool {
    loop {
        match (one.next(), two.next()) {
            (None, None) => return true,
            (Some(a), Some(b)) if same(&a, &b) => {}
            _ => return false,
        }
    }
}
