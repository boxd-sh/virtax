//! A kind held as a list, its rows known by their position in it: rows are
//! only ever put last or written where they stand, so a position never
//! changes and blob order is position order. The rows are held in chunks a
//! copy shares until one of them writes a chunk, which it then copies alone.

use std::fmt::Debug;
use std::sync::Arc;

use rpds::VectorSync;

use std::ops::RangeBounds;

use super::kinds::{Feeds, Holding, Registered, Unreadable};
use super::table::{Field, Has, Index, Indexes, tally};
use super::{Rows, State};

/// A kind of the agreed state held as a [`Listed`]: keyed by its position,
/// with what its holding keeps beside its rows.
pub trait Listing: Feeds + Field<Key = u64> {
    type Beside: Beside<Self::Row>;
    type Indexes: Indexes<Self>;
}

/// What a list keeps beside its rows, worked out from each row as it is
/// listed and at the position it is listed at; a row written where it
/// stands changes none of it.
pub trait Beside<R>: Default + Clone + Send + Sync + 'static {
    /// What is gathered while a whole list is read, made into the shared
    /// form once at its end.
    type Gathering: Default;

    fn gather(gathering: &mut Self::Gathering, row: &R, position: u64);

    fn gathered(gathering: Self::Gathering) -> Self;

    /// Notes `row` listed last, at `position`.
    fn listed(&mut self, row: &R, position: u64);
}

/// Nothing kept beside a list's rows.
impl<R> Beside<R> for () {
    type Gathering = ();

    fn gather((): &mut (), _: &R, _: u64) {}

    fn gathered((): ()) -> Self {}

    fn listed(&mut self, _: &R, _: u64) {}
}

const CHUNK: usize = 64;

/// The rows of a [`Listing`] in position order, with what is kept beside.
pub struct Listed<L: Listing> {
    chunks: VectorSync<Arc<Vec<L::Row>>>,
    len: u64,
    beside: L::Beside,
    indexes: L::Indexes,
}

impl<L: Listing> Default for Listed<L> {
    fn default() -> Self {
        Self {
            chunks: VectorSync::new_sync(),
            len: 0,
            beside: L::Beside::default(),
            indexes: L::Indexes::default(),
        }
    }
}

/// A copy shares every chunk; a write to either copies the chunk it writes.
impl<L: Listing> Clone for Listed<L> {
    fn clone(&self) -> Self {
        Self {
            chunks: self.chunks.clone(),
            len: self.len,
            beside: self.beside.clone(),
            indexes: self.indexes.clone(),
        }
    }
}

/// The same rows at the same positions: what is kept beside and the
/// indexes follow from them.
impl<L: Listing> PartialEq for Listed<L> {
    fn eq(&self, other: &Self) -> bool {
        tally(0, 0, 2);
        self.len == other.len
            && self
                .chunks
                .iter()
                .zip(other.chunks.iter())
                .all(|(one, two)| Arc::ptr_eq(one, two) || one == two)
    }
}

impl<L: Listing> Debug for Listed<L> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.chunks.iter().flat_map(|chunk| chunk.iter()))
            .finish()
    }
}

/// The chunk of `position` and its place in it.
fn split(position: u64) -> Option<(usize, usize)> {
    let chunk = usize::try_from(position / CHUNK as u64).ok()?;
    let within = usize::try_from(position % CHUNK as u64).ok()?;
    Some((chunk, within))
}

impl<L: Listing> Listed<L> {
    /// How many rows are listed: the position the next row is listed at.
    pub fn listed(&self) -> u64 {
        self.len
    }

    /// The row at `position`.
    pub fn get(&self, position: u64) -> Option<&L::Row> {
        tally(1, 0, 0);
        self.row(position)
    }

    fn row(&self, position: u64) -> Option<&L::Row> {
        let (chunk, within) = split(position)?;
        self.chunks.get(chunk)?.get(within)
    }

    /// Every row in position order: a walk of the whole kind.
    pub fn rows(&self) -> impl Iterator<Item = &L::Row> + '_ {
        tally(0, 0, 1);
        self.chunks.iter().flat_map(|chunk| chunk.iter())
    }

    /// Every row with its position, in position order: a walk of the whole
    /// kind.
    pub fn positioned(&self) -> impl Iterator<Item = (u64, &L::Row)> + '_ {
        (0..).zip(self.rows())
    }

    /// What is kept beside the rows.
    pub fn beside(&self) -> &L::Beside {
        &self.beside
    }

    /// The rows holding exactly `value` of index `I`, with their positions,
    /// in position order.
    pub fn on<'a, I: Index<L>>(
        &'a self,
        value: &I::Value,
    ) -> impl Iterator<Item = (u64, &'a L::Row)> + use<'a, L, I>
    where
        L::Indexes: Has<L, I>,
    {
        self.indexes
            .entries()
            .holding(value)
            .filter_map(|position| self.get(*position).map(|row| (*position, row)))
    }

    /// The rows holding the values of index `I` in `values`, with their
    /// positions, in value-then-position order.
    pub fn within<I: Index<L>>(
        &self,
        values: impl RangeBounds<I::Value>,
    ) -> impl Iterator<Item = (u64, &L::Row)>
    where
        L::Indexes: Has<L, I>,
    {
        self.indexes
            .entries()
            .keys(values)
            .filter_map(|position| self.get(*position).map(|row| (*position, row)))
    }

    /// How many rows hold `value` of index `I`.
    pub fn count<I: Index<L>>(&self, value: &I::Value) -> u64
    where
        L::Indexes: Has<L, I>,
    {
        tally(1, 0, 0);
        self.indexes.entries().count(value)
    }

    /// Every value of index `I` some row holds, in value order: a walk of
    /// the index, not of the rows.
    pub fn values<I: Index<L>>(&self) -> impl Iterator<Item = &I::Value>
    where
        L::Indexes: Has<L, I>,
    {
        tally(0, 0, 1);
        self.indexes.entries().held_values()
    }

    /// Index `I`'s entries as they are held, for the tests.
    #[cfg(test)]
    pub(crate) fn entries<I: Index<L>>(&self) -> Vec<(I::Value, Vec<u64>)>
    where
        L::Indexes: Has<L, I>,
    {
        self.indexes.entries().all()
    }

    /// Puts `row` last and answers its position.
    pub(crate) fn push(&mut self, row: L::Row) -> u64 {
        tally(0, 1, 0);
        let position = self.len;
        self.beside.listed(&row, position);
        self.indexes.write(&position, None, Some(&row));
        let last = self.chunks.len().checked_sub(1);
        match last.and_then(|last| self.chunks.get_mut(last)) {
            Some(chunk) if chunk.len() < CHUNK => Arc::make_mut(chunk).push(row),
            Some(_) | None => {
                let mut chunk = Vec::with_capacity(CHUNK);
                chunk.push(row);
                self.chunks.push_back_mut(Arc::new(chunk));
            }
        }
        self.len += 1;
        position
    }

    /// Writes `row` at `position` and answers the row it replaced; nothing
    /// changes when no row stands there.
    pub(crate) fn set(&mut self, position: u64, row: L::Row) -> Option<L::Row> {
        tally(0, 1, 0);
        let (chunk, within) = split(position)?;
        let before = self.chunks.get(chunk)?.get(within)?;
        self.indexes.write(&position, Some(before), Some(&row));
        let chunk = self.chunks.get_mut(chunk)?;
        let held = Arc::make_mut(chunk).get_mut(within)?;
        Some(std::mem::replace(held, row))
    }

    /// Whether `self` and `other` hold the chunk of `position` in common: a
    /// copy shares every chunk neither has written since.
    #[cfg(test)]
    pub(crate) fn shares(&self, other: &Self, position: u64) -> bool {
        split(position)
            .and_then(|(chunk, _)| Some((self.chunks.get(chunk)?, other.chunks.get(chunk)?)))
            .is_some_and(|(one, two)| Arc::ptr_eq(one, two))
    }
}

/// Rows in their order, gathered chunk by chunk: never a whole list of them
/// beside the chunks.
impl<L: Listing> FromIterator<L::Row> for Listed<L> {
    fn from_iter<I: IntoIterator<Item = L::Row>>(rows: I) -> Self {
        let mut chunks = VectorSync::new_sync();
        let mut gathering = <L::Beside as Beside<L::Row>>::Gathering::default();
        let mut len = 0;
        let mut chunk = Vec::with_capacity(CHUNK);
        for row in rows {
            L::Beside::gather(&mut gathering, &row, len);
            chunk.push(row);
            len += 1;
            if chunk.len() == CHUNK {
                let full = std::mem::replace(&mut chunk, Vec::with_capacity(CHUNK));
                chunks.push_back_mut(Arc::new(full));
            }
        }
        if !chunk.is_empty() {
            chunks.push_back_mut(Arc::new(chunk));
        }
        let indexes = L::Indexes::of(|| (0..).zip(chunks.iter().flat_map(|chunk| chunk.iter())));
        Self {
            chunks,
            len,
            beside: L::Beside::gathered(gathering),
            indexes,
        }
    }
}

impl<L: Listing> Holding for Listed<L> {
    type Kind = L;

    fn of(rows: impl Iterator<Item = Result<L::Row, Unreadable>>) -> Result<Self, Unreadable> {
        let mut failed = None;
        let listed = rows
            .map_while(|read| read.map_err(|unread| failed = Some(unread)).ok())
            .collect();
        match failed {
            Some(unread) => Err(unread),
            None => Ok(listed),
        }
    }

    fn rows(&self) -> impl Iterator<Item = &L::Row> {
        Listed::rows(self)
    }

    fn len(&self) -> usize {
        usize::try_from(self.len).unwrap_or(usize::MAX)
    }

    fn held(&self, key: &u64) -> Option<&L::Row> {
        self.row(*key)
    }

    /// The rows listed anew in the order `order` gives by their positions,
    /// each at its new position: a list's writes never take a row out, so
    /// listing anew is the only other order its rows can stand in.
    fn put_again(state: &mut State, order: &[usize])
    where
        L: Registered<Holding = Self>,
    {
        let held = L::holding(&state.tables);
        let rows: Vec<&L::Row> = held.rows().collect();
        let anew: Self = order
            .iter()
            .filter_map(|at| rows.get(*at))
            .map(|row| (*row).clone())
            .collect();
        *L::holding_mut(&mut state.tables) = anew;
        *L::touched_mut(&mut state.touched) = Some(Rows::Whole);
    }
}

#[cfg(test)]
mod tests;
