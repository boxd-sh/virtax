//! The order the cluster took its things in, kept beside them from the fifth
//! rules: for each ordered kind a kind of its own, [`Taken`], keyed by the
//! number each thing was taken in under, and one [`Counters`] row per
//! ordered kind with the last number given. A thing's record never holds
//! its number, so no answer of the control API carries anything about
//! order; all that shows of it is the order of a list.
//!
//! The layer writes them, in the same change as the thing
//! ([`State::put`], [`State::delete`]): a thing put under a key it did not
//! hold is given the next number, a put that replaces a row keeps it, and a
//! delete takes it out, so a thing made again stands last. The counter
//! never goes back. Below the fifth rules nothing is written here, and the
//! order is where the thing stands; at the raise every thing that is there
//! is numbered in the order it stands in ([`numbered`]).

use std::fmt::Debug;
use std::marker::PhantomData;

use super::kinds::{Feeds, Held};
use super::layer::State;
use super::table::{Clash, Entries, Field, Has, Index, Indexes, Kind, NoIndexes};
use crate::proto;

/// A kind whose things are taken in under a number kept beside them: its
/// [`Taken`] kind is held under `TAKEN`. Declared with [`ordered!`](crate::ordered).
pub trait Ordered: Held<Key = String> {
    const TAKEN: &'static str;
}

/// The numbers the things of `K` were taken in under, by number.
pub struct Taken<K>(PhantomData<K>);

/// A [`Taken`] kind held in the list: what a walk or a write of it needs
/// to know of its rows and its index.
pub trait Beside<K: Ordered>:
    Held + Field<Key = u64, Row = proto::TakenIn> + Kind<Indexes = TakenIndexes<K>>
{
}

impl<K: Ordered> Field for Taken<K> {
    const FIELD: &'static str = K::TAKEN;
    type Key = u64;
    type Row = proto::TakenIn;
}

impl<K: Ordered> Kind for Taken<K> {
    type Indexes = TakenIndexes<K>;

    fn key(row: &proto::TakenIn) -> u64 {
        row.number
    }
}

impl<K: Ordered> Feeds for Taken<K> {}

/// The number of a thing, by the thing's key: one number a thing.
pub struct TakenThing;

impl<K: Ordered> Index<Taken<K>> for TakenThing {
    const NAME: &'static str = "TakenThing";
    const UNIQUE: bool = true;
    type Value = String;

    fn values(row: &proto::TakenIn) -> impl IntoIterator<Item = String> {
        Some(row.thing.clone())
    }
}

/// The one index of a [`Taken`] kind.
pub struct TakenIndexes<K: Ordered> {
    thing: Entries<Taken<K>, TakenThing>,
}

impl<K: Ordered> Default for TakenIndexes<K> {
    fn default() -> Self {
        Self {
            thing: Entries::default(),
        }
    }
}

impl<K: Ordered> Clone for TakenIndexes<K> {
    fn clone(&self) -> Self {
        Self {
            thing: self.thing.clone(),
        }
    }
}

impl<K: Ordered> PartialEq for TakenIndexes<K> {
    fn eq(&self, other: &Self) -> bool {
        self.thing == other.thing
    }
}

impl<K: Ordered> Debug for TakenIndexes<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TakenIndexes")
            .field("thing", &self.thing)
            .finish()
    }
}

impl<K: Ordered> Indexes<Taken<K>> for TakenIndexes<K> {
    type Clash = Clash<u64>;

    fn clash(&self, key: &u64, row: &proto::TakenIn) -> Result<(), Clash<u64>> {
        self.thing.clash(key, row)
    }

    fn write(
        &mut self,
        key: &u64,
        before: Option<&proto::TakenIn>,
        after: Option<&proto::TakenIn>,
    ) {
        let gone = Entries::<Taken<K>, TakenThing>::values(before);
        let made = Entries::<Taken<K>, TakenThing>::values(after);
        self.thing.write(key, gone, made);
    }
}

impl<K: Ordered> Has<Taken<K>, TakenThing> for TakenIndexes<K> {
    fn entries(&self) -> &Entries<Taken<K>, TakenThing> {
        &self.thing
    }
}

/// The last number given for each ordered kind, by the kind's field.
pub struct Counters;

impl Field for Counters {
    const FIELD: &'static str = "counted";
    type Key = String;
    type Row = proto::Counter;
}

impl Kind for Counters {
    type Indexes = NoIndexes;

    fn key(row: &proto::Counter) -> String {
        row.kind.clone()
    }
}

impl Feeds for Counters {}

/// The kinds kept beside the ordered kinds, by field: what the layer writes
/// of their order, in key order by construction, which no write of theirs
/// puts in another order and nothing reads but [`State::taken_order`].
pub const KEPT_BESIDE: &[&str] = &[
    <Taken<super::Members> as Field>::FIELD,
    Counters::FIELD,
    <Taken<super::Networks> as Field>::FIELD,
    <Taken<super::Ports> as Field>::FIELD,
    <Taken<super::Gateways> as Field>::FIELD,
    <Taken<super::Machines> as Field>::FIELD,
    <Taken<super::Hosts> as Field>::FIELD,
    <Taken<super::Zones> as Field>::FIELD,
    <Taken<super::Certificates> as Field>::FIELD,
    <Taken<super::Stores> as Field>::FIELD,
    <Taken<super::Keys> as Field>::FIELD,
    <Taken<super::Credentials> as Field>::FIELD,
    <Taken<super::Points> as Field>::FIELD,
    <Taken<super::Disks> as Field>::FIELD,
];

/// The ordered kinds, by field: each takes its order for an answer or a
/// choice among equals from [`State::taken_order`] alone.
pub const ORDERED: &[&str] = &[
    <super::Members as Field>::FIELD,
    <super::Networks as Field>::FIELD,
    <super::Ports as Field>::FIELD,
    <super::Gateways as Field>::FIELD,
    <super::Machines as Field>::FIELD,
    <super::Hosts as Field>::FIELD,
    <super::Zones as Field>::FIELD,
    <super::Certificates as Field>::FIELD,
    <super::Stores as Field>::FIELD,
    <super::Keys as Field>::FIELD,
    <super::Credentials as Field>::FIELD,
    <super::Points as Field>::FIELD,
    <super::Disks as Field>::FIELD,
];

/// What a write of the layer did to a thing of an ordered kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taking {
    /// Put under a key the kind did not hold.
    In,
    /// Taken out.
    Out,
}

/// Declares `kind` ordered, its [`Taken`] kind held under `field`: the
/// kind's writes from the fifth rules then number its things beside them.
/// Its [`Feeds`] is made here; the kind's Taken and the counters are lines
/// of [`held!`](super::kinds)'s list, and its field a line of the agreed
/// state.
#[macro_export]
macro_rules! ordered {
    ($kind:ty => $field:literal; feeds itself) => {
        impl $crate::state::Ordered for $kind {
            const TAKEN: &'static str = $field;
        }

        impl $crate::state::KeptBeside<$kind> for $crate::state::TakenOf<$kind> {}
    };
    ($kind:ty => $field:literal) => {
        impl $crate::state::Ordered for $kind {
            const TAKEN: &'static str = $field;
        }

        impl $crate::state::KeptBeside<$kind> for $crate::state::TakenOf<$kind> {}

        impl $crate::state::Feeds for $kind {
            fn taken(
                state: &mut $crate::state::State,
                key: &String,
                taking: $crate::state::Taking,
            ) {
                $crate::state::taken::taken::<$kind>(state, key, taking);
            }
        }
    };
}

/// The layer's write of the number of `key` of `K`, from the fifth rules.
pub fn taken<K: Ordered>(state: &mut State, key: &str, taking: Taking)
where
    Taken<K>: Beside<K>,
{
    match taking {
        Taking::In => {
            let number = next::<K>(state);
            given::<K>(state, key, number);
        }
        Taking::Out => {
            let number = state
                .table::<Taken<K>>()
                .on::<TakenThing>(&key.to_owned())
                .map(|row| row.number)
                .next();
            if let Some(number) = number {
                state.delete::<Taken<K>>(&number);
            }
        }
    }
}

/// The next number of `K`, counted: the last given, one more.
fn next<K: Ordered>(state: &mut State) -> u64 {
    let field = K::FIELD.to_owned();
    let number = state
        .table::<Counters>()
        .get(&field)
        .map_or(0, |counter| counter.given)
        + 1;
    let Ok(_) = state.put::<Counters>(proto::Counter {
        kind: field,
        given: number,
    });
    number
}

fn given<K: Ordered>(state: &mut State, key: &str, number: u64)
where
    Taken<K>: Beside<K>,
{
    let row = proto::TakenIn {
        number,
        thing: key.to_owned(),
    };
    if let Err(clash) = state.put::<Taken<K>>(row) {
        panic!(
            "{} has two numbers for one thing, or one number twice: {clash:?}",
            K::TAKEN
        );
    }
}

/// The raise's step for `K`: every thing of `K` numbered by its rank in the
/// order it stands in, the first 1, and the counter at the last.
pub fn numbered<K: Ordered>(state: &mut State)
where
    Taken<K>: Beside<K>,
{
    let keys: Vec<String> = state.table::<K>().in_order().map(K::key).collect();
    let mut last = 0;
    for (rank, key) in (1..).zip(&keys) {
        given::<K>(state, key, rank);
        last = rank;
    }
    let Ok(_) = state.put::<Counters>(proto::Counter {
        kind: K::FIELD.to_owned(),
        given: last,
    });
}

impl State {
    /// `rows` of `K` in the order the cluster took them in: from the fifth
    /// rules by the numbers kept beside them, each found by its thing,
    /// below them as `rows` gives them. For a list read through an index,
    /// which walks no kind to sort it.
    pub fn in_taken_order<'a, K: Ordered>(
        &'a self,
        rows: impl Iterator<Item = &'a K::Row>,
    ) -> Vec<&'a K::Row>
    where
        Taken<K>: Beside<K>,
    {
        let mut rows: Vec<&K::Row> = rows.collect();
        let taken = self.table::<Taken<K>>();
        rows.sort_by_cached_key(|row| {
            taken
                .on::<TakenThing>(&K::key(row))
                .map(|taken| taken.number)
                .next()
                .unwrap_or(u64::MAX)
        });
        rows
    }

    /// The things of `K` in the order the cluster took them in, the first
    /// first: from the fifth rules by the numbers kept beside them, below
    /// them where they stand. The one walk of an ordered kind for an answer
    /// or for a choice among equals.
    pub fn taken_order<K: Ordered>(&self) -> Box<dyn Iterator<Item = &K::Row> + '_>
    where
        Taken<K>: Beside<K>,
    {
        Box::new(
            self.table::<Taken<K>>()
                .in_order()
                .filter_map(|taken| self.table::<K>().get(&taken.thing)),
        )
    }
}
