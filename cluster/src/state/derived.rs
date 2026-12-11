//! What is worked out from the rows of several kinds together: the hook a
//! kind's writes feed, beside the indexes, which belong to one kind each.
//! Like an index, a derivation is built again whenever a state is taken in,
//! kept in the same put and delete as the rows that feed it, and never
//! kept nor agreed, so adding one needs no migration and no raise of the
//! rules unless an outcome comes to depend on it.

use rpds::RedBlackTreeMapSync;

use crate::proto;

/// How many rows stand for each value: a count kept as rows are put and
/// deleted, whose copies share every part they did not change.
pub struct Counted<V: Ord + Clone> {
    counts: RedBlackTreeMapSync<V, u64>,
    /// While a whole state is taken in: the counts gathered in a plain map,
    /// made shared once by [`Counted::gathered`].
    gathering: Option<std::collections::BTreeMap<V, u64>>,
}

impl<V: Ord + Clone> Counted<V> {
    /// One more row stands for `value`.
    pub fn add(&mut self, value: V) {
        if let Some(gathering) = &mut self.gathering {
            *gathering.entry(value).or_default() += 1;
            return;
        }
        let count = self.counts.get(&value).copied().unwrap_or(0);
        self.counts.insert_mut(value, count + 1);
    }

    /// One row fewer stands for `value`; a value no row stands for is gone.
    ///
    /// # Panics
    ///
    /// When no row stood for `value`: what feeds the count fed it a row it
    /// never added, so the count is out of step with the rows. The panic
    /// ends the task applying the change, and the node's raft stops as on any
    /// fault of its state machine: it applies, votes and answers no more, and
    /// its state stays as it stood, the change perhaps half applied (the
    /// write that fed the count is not made: a state works out what a write
    /// feeds on a copy before it writes). Started
    /// again, the node applies that change again and panics again; every node
    /// of one build does the same at the same change, since the rows are the
    /// same on all of them. The count's own tests and every feeder's are what
    /// keep it from happening.
    pub fn take(&mut self, value: &V) {
        if let Some(gathering) = &mut self.gathering {
            match gathering.get_mut(value) {
                Some(1) => {
                    gathering.remove(value);
                }
                Some(count) => *count -= 1,
                None => panic!("a count taken from a value no row stood for"),
            }
            return;
        }
        match self.counts.get(value).copied() {
            Some(1) => {
                self.counts.remove_mut(value);
            }
            Some(count) => {
                self.counts.insert_mut(value.clone(), count - 1);
            }
            None => panic!("a count taken from a value no row stood for"),
        }
    }

    /// An empty count that gathers in a plain map, for a whole state taken
    /// in: read nothing of it before [`Counted::gathered`] makes it.
    pub(super) fn gathering() -> Self {
        Self {
            counts: RedBlackTreeMapSync::new_sync(),
            gathering: Some(std::collections::BTreeMap::new()),
        }
    }

    /// What was gathered, made shared once: the same counts as each value
    /// added one at a time.
    pub(super) fn gathered(mut self) -> Self {
        if let Some(gathering) = self.gathering.take() {
            for (value, count) in gathering {
                self.counts.insert_mut(value, count);
            }
        }
        self
    }

    /// How many rows stand for `value`.
    pub fn count(&self, value: &V) -> u64 {
        super::table::tally(1, 0, 0);
        self.counts.get(value).copied().unwrap_or(0)
    }

    /// Whether some row stands for `value`.
    pub fn holds(&self, value: &V) -> bool {
        self.count(value) > 0
    }

    /// How many values some row stands for.
    pub fn len(&self) -> usize {
        self.counts.size()
    }

    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }

    /// Every value some row stands for, with its count, in value order: a
    /// walk of the whole count.
    pub fn values(&self) -> impl Iterator<Item = (&V, u64)> {
        super::table::tally(0, 0, 1);
        self.counts.iter().map(|(value, count)| (value, *count))
    }

    /// `by` more stand for `value`: a row that stands for it `by` times.
    pub fn add_by(&mut self, value: V, by: u64) {
        if by == 0 {
            return;
        }
        if let Some(gathering) = &mut self.gathering {
            *gathering.entry(value).or_default() += by;
            return;
        }
        let count = self.counts.get(&value).copied().unwrap_or(0);
        self.counts.insert_mut(value, count + by);
    }

    /// `by` fewer stand for `value`; a value none stands for is gone.
    ///
    /// # Panics
    ///
    /// When fewer than `by` stood for `value`, as [`Counted::take`].
    pub fn take_by(&mut self, value: &V, by: u64) {
        if by == 0 {
            return;
        }
        let held = match &self.gathering {
            Some(gathering) => gathering.get(value).copied(),
            None => self.counts.get(value).copied(),
        };
        let left = held
            .and_then(|held| held.checked_sub(by))
            .expect("a count taken from a value fewer rows stood for");
        match (&mut self.gathering, left) {
            (Some(gathering), 0) => {
                gathering.remove(value);
            }
            (Some(gathering), left) => {
                gathering.insert(value.clone(), left);
            }
            (None, 0) => {
                self.counts.remove_mut(value);
            }
            (None, left) => {
                self.counts.insert_mut(value.clone(), left);
            }
        }
    }

    /// Moves a row from the values `gone` to the values `made`.
    pub fn moved(&mut self, gone: impl IntoIterator<Item = V>, made: impl IntoIterator<Item = V>) {
        for value in made {
            self.add(value);
        }
        for value in gone {
            self.take(&value);
        }
    }
}

impl<V: Ord + Clone> Default for Counted<V> {
    fn default() -> Self {
        Self {
            counts: RedBlackTreeMapSync::new_sync(),
            gathering: None,
        }
    }
}

impl<V: Ord + Clone> Clone for Counted<V> {
    fn clone(&self) -> Self {
        Self {
            counts: self.counts.clone(),
            gathering: self.gathering.clone(),
        }
    }
}

impl<V: Ord + Clone> PartialEq for Counted<V> {
    fn eq(&self, other: &Self) -> bool {
        self.counts == other.counts && self.gathering == other.gathering
    }
}

impl<V: Ord + Clone + std::fmt::Debug> std::fmt::Debug for Counted<V> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.counts.iter()).finish()
    }
}

/// A stored layer as the rows that refer to it name it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LayerRef {
    Disk(String),
    Memory(String),
    State(String),
}

impl LayerRef {
    pub fn of(name: &proto::StoredLayerName) -> Option<Self> {
        use proto::stored_layer_name::Name;
        match name.name.as_ref()? {
            Name::Disk(name) => Some(Self::Disk(name.clone())),
            Name::Memory(name) => Some(Self::Memory(name.clone())),
            Name::State(point) => Some(Self::State(point.clone())),
        }
    }
}

/// Everything worked out from the rows of several kinds: fed by every held
/// kind's writes ([`Feeds::feed`](super::Feeds::feed)) and by every row when
/// a state is taken in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Derived {
    /// The stored layers some row refers to, with how many rows do: what
    /// the pool's collection asks of a layer (apply::pool's `Referenced`).
    /// Fed, as their kinds become tables: disk layers by volumes' chains
    /// and images; memory layers by points taken and machines' regions;
    /// state layers by points, points taken and what is carried.
    pub(super) layers: Counted<LayerRef>,
    /// From rules 5, the places taken on each pool volume, held and sealed
    /// apart, fed by the runs of places: what is free on a volume is its
    /// size less these, with no walk.
    pub(super) places: Counted<(String, super::runs::Taking)>,
    /// Accounts by directory, fed by the accounts table: the hook's own
    /// proof until a real feeder is converted.
    #[cfg(test)]
    pub(super) directories: Counted<String>,
}

impl Derived {
    /// Everything derived, empty and gathering, for a whole state taken in:
    /// read nothing of it before [`Derived::gathered`] makes it.
    pub(super) fn gathering() -> Self {
        Self {
            layers: Counted::gathering(),
            places: Counted::gathering(),
            #[cfg(test)]
            directories: Counted::gathering(),
        }
    }

    /// What was gathered, made shared once.
    pub(super) fn gathered(self) -> Self {
        Self {
            layers: self.layers.gathered(),
            places: self.places.gathered(),
            #[cfg(test)]
            directories: self.directories.gathered(),
        }
    }
}

/// Asked only by the state's own tests until every kind that refers to a
/// stored layer feeds `layers`: before that a layer counted as referred to
/// by no row may still be referred to by a kind not yet a table. The pull
/// request of P8 that converts the last such kind opens both to the crate,
/// for the pool's collection.
impl Derived {
    /// From rules 5, how many places of pool volume `on` are taken as
    /// `taking` says, counted as the runs are written.
    pub fn places_taken(&self, on: &str, taking: super::runs::Taking) -> u64 {
        self.places.count(&(String::from(on), taking))
    }
}

impl Derived {
    /// Whether some row of a converted kind refers to `layer`.
    #[cfg(test)]
    pub(super) fn referenced(&self, layer: &proto::StoredLayerName) -> bool {
        LayerRef::of(layer).is_some_and(|layer| self.layers.holds(&layer))
    }

    /// The stored layers rows refer to, counted.
    #[cfg(test)]
    pub(super) fn layers(&self) -> &Counted<LayerRef> {
        &self.layers
    }
}
