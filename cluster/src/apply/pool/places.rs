//! What keeps the pool's places for a node's state: the agreed state's
//! segments, held apart from the rest of it, in their order, in a vector
//! whose copies share what they have in common, so that a copy of the state
//! does not copy every place; and, beside them, where each place is and
//! which places each layer has, kept in step with every write, so that a
//! change finds what it touches without going through every place.
//!
//! What is worked out beside the places is never part of the agreed state:
//! it is built again from the places whenever they are taken in whole, and
//! compared with one built again by [`Places::is_whole`].

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use rpds::{RedBlackTreeMapSync, VectorSync};

use super::{layer_of, proto};
use proto::segment::Use;

/// The pool's places in position order, where each is and which places
/// each layer has, and the positions written since they were last taken
/// ([`Places::take_touched`]).
#[derive(Clone, Default)]
pub struct Places {
    all: Chunked<proto::Segment, 256>,
    touched: BTreeSet<u32>,
    index: Index,
    /// The layers some place of was written since the last collection.
    written: BTreeSet<LayerKey>,
    /// What the last collection found: none for places taken in whole,
    /// whose first collection looks at every layer.
    kept: Option<Arc<Kept>>,
}

/// What the last collection found: the layers something referred to, by
/// their [`layer_hash`], and the members, by name, in order.
#[derive(PartialEq)]
pub(super) struct Kept {
    pub(super) referenced: HashSet<u64>,
    pub(super) members: Vec<String>,
}

/// Places at multiples of this size of their pool volume are found in a
/// vector by their `at` over it; others in a map of their own.
const GRID: u64 = super::super::SEGMENT;

/// The most places of a pool volume found by the vector: past it (a pool
/// volume of a PiB at 64 MiB) a place is found in the map.
const GRID_MOST: u64 = 1 << 24;

/// No place there.
const NONE: u32 = u32::MAX;

/// A layer as the index orders it: by its [`layer_hash`] first, so that the
/// layers of a hash are found together.
type LayerKey = (u64, u8, String);

/// A layer and the positions of the places held or sealed for it.
pub(super) type LayerPlaces<'a> = (&'a proto::StoredLayerName, &'a Arc<Vec<u32>>);

/// The kind of a layer, as [`layer_hash`] takes it.
pub(super) const DISK: u8 = 1;
pub(super) const MEMORY: u8 = 2;
pub(super) const STATE: u8 = 3;

/// A fixed hash of a layer's kind and name, the same in every process.
pub(super) fn layer_hash(kind: u8, name: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    kind.hash(&mut hasher);
    name.hash(&mut hasher);
    hasher.finish()
}

fn key(layer: &proto::StoredLayerName) -> LayerKey {
    use proto::stored_layer_name::Name;
    let (kind, name) = match &layer.name {
        Some(Name::Disk(name)) => (DISK, name.as_str()),
        Some(Name::Memory(name)) => (MEMORY, name.as_str()),
        Some(Name::State(point)) => (STATE, point.as_str()),
        None => (0, ""),
    };
    (layer_hash(kind, name), kind, String::from(name))
}

/// Where the places of one pool volume are, by `at`, and how many are held
/// and sealed.
#[derive(Clone, Default, PartialEq)]
struct Volume {
    /// The first place at each multiple of [`GRID`], by `at / GRID`.
    grid: Chunked<u32, 1024>,
    /// The first place at every other `at`.
    off: RedBlackTreeMapSync<u64, u32>,
    held: u64,
    sealed: u64,
}

impl Volume {
    fn first(&self, at: u64) -> Option<u32> {
        let found = match on_grid(at) {
            Some(slot) => self.grid.get(slot).copied(),
            None => self.off.get(&at).copied(),
        };
        found.filter(|position| *position != NONE)
    }

    /// Notes the place at `at` as `position`; false when a place is there
    /// already.
    fn note(&mut self, at: u64, position: u32) -> bool {
        if self.first(at).is_some() {
            return false;
        }
        match on_grid(at) {
            Some(slot) => {
                self.grid.grow(slot + 1, NONE);
                self.grid.set(slot, position);
            }
            None => {
                self.off.insert_mut(at, position);
            }
        }
        true
    }

    fn count(&mut self, with: Option<&Use>, by: i64) {
        let count = match with {
            Some(Use::Held(_)) => &mut self.held,
            Some(Use::Sealed(_)) => &mut self.sealed,
            Some(Use::Free(_)) | None => return,
        };
        *count = count.wrapping_add_signed(by);
    }

    /// The first places from `from` up to `to`, in no set order.
    fn within(&self, from: u64, to: u64) -> Vec<u32> {
        let mut found = Vec::new();
        let first = from.div_ceil(GRID);
        let last = to.div_ceil(GRID).min(self.grid.len() as u64);
        for slot in first..last {
            if let Some(position) = self.grid.get(slot as usize).filter(|p| **p != NONE) {
                found.push(*position);
            }
        }
        found.extend(self.off.range(from..to).map(|(_, position)| *position));
        found
    }
}

fn on_grid(at: u64) -> Option<usize> {
    (at.is_multiple_of(GRID) && at / GRID < GRID_MOST).then_some((at / GRID) as usize)
}

/// Where each place is and which places each layer has.
#[derive(Clone, Default, PartialEq)]
struct Index {
    volumes: BTreeMap<String, Volume>,
    /// Each layer some place is held or sealed for, with those places in
    /// position order.
    layers: RedBlackTreeMapSync<LayerKey, (proto::StoredLayerName, Arc<Vec<u32>>)>,
    /// Whether some place is listed more than once: then a place is looked
    /// for through every place.
    named_again: bool,
}

impl Index {
    fn built(all: &Chunked<proto::Segment, 256>) -> Self {
        /// A volume's index as it is built, in plain collections.
        #[derive(Default)]
        struct Building {
            grid: Vec<u32>,
            off: BTreeMap<u64, u32>,
            held: u64,
            sealed: u64,
        }
        let mut named_again = false;
        let mut layers: std::collections::HashMap<
            &proto::StoredLayerName,
            Vec<u32>,
            super::Quickly,
        > = std::collections::HashMap::default();
        let mut volumes: BTreeMap<&str, Building> = BTreeMap::new();
        for (position, segment) in all.iter().enumerate() {
            let position = position_of(position);
            let volume = match volumes.get_mut(segment.on.as_str()) {
                Some(volume) => volume,
                None => volumes.entry(segment.on.as_str()).or_default(),
            };
            let noted = match on_grid(segment.at) {
                Some(slot) => {
                    if volume.grid.len() <= slot {
                        volume.grid.resize(slot + 1, NONE);
                    }
                    match volume.grid[slot] {
                        NONE => {
                            volume.grid[slot] = position;
                            true
                        }
                        _ => false,
                    }
                }
                None => match volume.off.entry(segment.at) {
                    std::collections::btree_map::Entry::Vacant(vacant) => {
                        vacant.insert(position);
                        true
                    }
                    std::collections::btree_map::Entry::Occupied(_) => false,
                },
            };
            named_again |= !noted;
            match segment.r#use {
                Some(Use::Held(_)) => volume.held += 1,
                Some(Use::Sealed(_)) => volume.sealed += 1,
                Some(Use::Free(_)) | None => {}
            }
            if let Some(layer) = layer_of(segment) {
                layers.entry(layer).or_default().push(position);
            }
        }
        let mut index = Self {
            named_again,
            ..Self::default()
        };
        index.volumes = volumes
            .into_iter()
            .map(|(name, built)| {
                let mut off = RedBlackTreeMapSync::new_sync();
                for (at, position) in built.off {
                    off.insert_mut(at, position);
                }
                (
                    String::from(name),
                    Volume {
                        grid: Chunked::from_vec(built.grid),
                        off,
                        held: built.held,
                        sealed: built.sealed,
                    },
                )
            })
            .collect();
        for (layer, positions) in layers {
            index
                .layers
                .insert_mut(key(layer), (layer.clone(), Arc::new(positions)));
        }
        index
    }

    /// Notes the place at `position`, listed last.
    fn listed(&mut self, position: u32, segment: &proto::Segment) {
        let volume = self.volumes.entry(segment.on.clone()).or_default();
        if !volume.note(segment.at, position) {
            self.named_again = true;
        }
        volume.count(segment.r#use.as_ref(), 1);
        if let Some(layer) = layer_of(segment) {
            self.add(layer, position);
        }
    }

    /// Notes that the place at `position` is used as `now`, not `was`.
    fn changed(&mut self, position: u32, on: &str, was: Option<&Use>, now: Option<&Use>) {
        if let Some(volume) = self.volumes.get_mut(on) {
            volume.count(was, -1);
            volume.count(now, 1);
        }
        let layer = |with: Option<&Use>| match with? {
            Use::Held(held) => held.layer.clone(),
            Use::Sealed(sealed) => sealed.layer.clone(),
            Use::Free(_) => None,
        };
        let (was, now) = (layer(was), layer(now));
        if was == now {
            return;
        }
        if let Some(was) = was {
            self.remove(&was, position);
        }
        if let Some(now) = now {
            self.add(&now, position);
        }
    }

    fn add(&mut self, layer: &proto::StoredLayerName, position: u32) {
        let key = key(layer);
        let mut positions: Vec<u32> = self
            .layers
            .get(&key)
            .map(|(_, positions)| positions.as_ref().clone())
            .unwrap_or_default();
        if let Err(at) = positions.binary_search(&position) {
            positions.insert(at, position);
        }
        self.layers
            .insert_mut(key, (layer.clone(), Arc::new(positions)));
    }

    fn remove(&mut self, layer: &proto::StoredLayerName, position: u32) {
        let key = key(layer);
        let Some((name, positions)) = self.layers.get(&key) else {
            return;
        };
        let mut positions = positions.as_ref().clone();
        if let Ok(at) = positions.binary_search(&position) {
            positions.remove(at);
        }
        match positions.is_empty() {
            true => {
                self.layers.remove_mut(&key);
            }
            false => {
                let name = name.clone();
                self.layers.insert_mut(key, (name, Arc::new(positions)));
            }
        }
    }
}

impl Places {
    /// The places `segments`, in their order, none of them touched.
    pub fn from_ordered(segments: impl IntoIterator<Item = proto::Segment>) -> Self {
        let all = Chunked::from_vec(segments.into_iter().collect());
        let index = Index::built(&all);
        Self {
            all,
            touched: BTreeSet::new(),
            index,
            written: BTreeSet::new(),
            kept: None,
        }
    }

    pub fn len(&self) -> usize {
        self.all.len()
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Every place, in position order.
    pub fn iter(&self) -> impl Iterator<Item = &proto::Segment> {
        self.all.iter()
    }

    pub fn get(&self, position: usize) -> Option<&proto::Segment> {
        self.all.get(position)
    }

    /// The position of the first place at `at` of pool volume `on`.
    pub(super) fn first(&self, on: &str, at: u64) -> Option<usize> {
        if self.index.named_again {
            return self
                .all
                .iter()
                .position(|segment| segment.on == on && segment.at == at);
        }
        let volume = self.index.volumes.get(on)?;
        volume.first(at).map(|position| position as usize)
    }

    /// The positions of every place at `at` of pool volume `on`, in order.
    pub(super) fn every_at(&self, on: &str, at: u64) -> Vec<usize> {
        match self.index.named_again {
            true => self
                .all
                .iter()
                .enumerate()
                .filter(|(_, segment)| segment.on == on && segment.at == at)
                .map(|(position, _)| position)
                .collect(),
            false => self.first(on, at).into_iter().collect(),
        }
    }

    /// The positions of the places held or sealed for `layer`, in order.
    pub(super) fn of_layer(&self, layer: &proto::StoredLayerName) -> Arc<Vec<u32>> {
        self.index
            .layers
            .get(&key(layer))
            .map(|(_, positions)| Arc::clone(positions))
            .unwrap_or_default()
    }

    /// Each layer some place is held or sealed for, in the index's order,
    /// with the positions of those places in position order.
    pub(super) fn layers(&self) -> impl Iterator<Item = (&proto::StoredLayerName, &Arc<Vec<u32>>)> {
        self.index
            .layers
            .iter()
            .map(|(_, (layer, positions))| (layer, positions))
    }

    /// The positions of the places of pool volume `on` from `from` up to
    /// `to`, in order.
    pub(super) fn within(&self, on: &str, from: u64, to: u64) -> Vec<usize> {
        if self.index.named_again {
            return self
                .all
                .iter()
                .enumerate()
                .filter(|(_, segment)| segment.on == on && (from..to).contains(&segment.at))
                .map(|(position, _)| position)
                .collect();
        }
        let Some(volume) = self.index.volumes.get(on) else {
            return Vec::new();
        };
        let mut found: Vec<usize> = volume
            .within(from, to)
            .into_iter()
            .map(|position| position as usize)
            .collect();
        found.sort_unstable();
        found
    }

    /// For each pool volume a place is listed on, by name, how many of its
    /// places are held and sealed.
    pub(super) fn counted(&self) -> impl Iterator<Item = (&str, u64, u64)> {
        self.index
            .volumes
            .iter()
            .map(|(on, volume)| (on.as_str(), volume.held, volume.sealed))
    }

    /// Gives the place at `position` the use `with`, which is touched.
    pub(super) fn set_use(&mut self, position: usize, with: Option<Use>) {
        let Some(known) = self.all.get(position) else {
            return;
        };
        let was = known.r#use.clone();
        let changed = proto::Segment {
            on: known.on.clone(),
            at: known.at,
            r#use: with,
        };
        for layer in [was.as_ref(), changed.r#use.as_ref()]
            .into_iter()
            .flatten()
            .filter_map(used_for)
        {
            self.written.insert(key(layer));
        }
        self.index.changed(
            position_of(position),
            &changed.on,
            was.as_ref(),
            changed.r#use.as_ref(),
        );
        self.all.set(position, changed);
        self.touched.insert(position_of(position));
    }

    /// Appends `segment` as the last place, which is touched.
    pub(super) fn push(&mut self, segment: proto::Segment) {
        let position = position_of(self.all.len());
        if let Some(layer) = layer_of(&segment) {
            self.written.insert(key(layer));
        }
        self.index.listed(position, &segment);
        self.all.push(segment);
        self.touched.insert(position);
    }

    /// The layers the collection looks at, given the layers something refers
    /// to now, by [`layer_hash`], and the members now: those whose places
    /// were written since the last collection and those that lost their last
    /// reference since then; or every layer (None) when the members changed,
    /// or when no collection has run since the places were taken in whole.
    pub(super) fn candidates(
        &self,
        referenced: &HashSet<u64>,
        members: &[String],
    ) -> Option<Vec<LayerPlaces<'_>>> {
        let kept = self.kept.as_ref()?;
        if kept.members != members {
            return None;
        }
        let mut keys: BTreeSet<&LayerKey> = self.written.iter().collect();
        for lost in kept.referenced.difference(referenced) {
            let from = (*lost, 0, String::new());
            keys.extend(
                self.index
                    .layers
                    .range(from..)
                    .take_while(|(key, _)| key.0 == *lost)
                    .map(|(key, _)| key),
            );
        }
        Some(
            keys.into_iter()
                .filter_map(|key| self.index.layers.get(key))
                .map(|(layer, positions)| (layer, positions))
                .collect(),
        )
    }

    /// Keeps what a collection found, and forgets which layers were written
    /// before it.
    pub(super) fn collected(&mut self, referenced: HashSet<u64>, members: Vec<String>) {
        self.written.clear();
        self.kept = Some(Arc::new(Kept {
            referenced,
            members,
        }));
    }

    /// Whether `other` keeps what this keeps from the last collection, and
    /// has the same layers written since: for tests.
    #[cfg(test)]
    pub(crate) fn keeps_as(&self, other: &Self) -> bool {
        self.kept.as_deref() == other.kept.as_deref() && self.written == other.written
    }

    /// The positions written since this was last asked, in order, appended
    /// ones included; none are touched after.
    pub fn take_touched(&mut self) -> BTreeSet<u32> {
        std::mem::take(&mut self.touched)
    }

    /// Whether what is worked out beside the places is what they give when
    /// it is worked out again from them.
    pub fn is_whole(&self) -> bool {
        self.index == Index::built(&self.all)
    }
}

/// Items in order, kept in chunks of `N` that copies share until one of them
/// writes to a chunk: a copy costs a handle per chunk, a write a chunk.
#[derive(Clone)]
struct Chunked<T, const N: usize> {
    chunks: VectorSync<Arc<Vec<T>>>,
    len: usize,
}

impl<T, const N: usize> Default for Chunked<T, N> {
    fn default() -> Self {
        Self {
            chunks: VectorSync::new_sync(),
            len: 0,
        }
    }
}

impl<T: Clone, const N: usize> Chunked<T, N> {
    fn from_vec(items: Vec<T>) -> Self {
        let len = items.len();
        let mut chunks = VectorSync::new_sync();
        let mut items = items.into_iter();
        loop {
            let chunk: Vec<T> = items.by_ref().take(N).collect();
            if chunk.is_empty() {
                break;
            }
            chunks.push_back_mut(Arc::new(chunk));
        }
        Self { chunks, len }
    }

    fn len(&self) -> usize {
        self.len
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn get(&self, at: usize) -> Option<&T> {
        self.chunks.get(at / N)?.get(at % N)
    }

    fn iter(&self) -> impl Iterator<Item = &T> {
        self.chunks.iter().flat_map(|chunk| chunk.iter())
    }

    fn set(&mut self, at: usize, item: T) {
        if let Some(chunk) = self.chunks.get_mut(at / N)
            && let Some(slot) = Arc::make_mut(chunk).get_mut(at % N)
        {
            *slot = item;
        }
    }

    fn push(&mut self, item: T) {
        let last = self.chunks.len().checked_sub(1);
        match last.and_then(|last| self.chunks.get_mut(last)) {
            Some(chunk) if chunk.len() < N => Arc::make_mut(chunk).push(item),
            _ => {
                let mut chunk = Vec::with_capacity(N);
                chunk.push(item);
                self.chunks.push_back_mut(Arc::new(chunk));
            }
        }
        self.len += 1;
    }

    /// Makes it at least `len` long, the new items `fill`.
    fn grow(&mut self, len: usize, fill: T) {
        while self.len < len {
            let last = self.chunks.len().checked_sub(1);
            match last.and_then(|last| self.chunks.get_mut(last)) {
                Some(chunk) if chunk.len() < N => {
                    let more = (N - chunk.len()).min(len - self.len);
                    Arc::make_mut(chunk).extend(std::iter::repeat_n(fill.clone(), more));
                    self.len += more;
                }
                _ => {
                    let more = N.min(len - self.len);
                    self.chunks
                        .push_back_mut(Arc::new(vec![fill.clone(); more]));
                    self.len += more;
                }
            }
        }
    }
}

impl<T: PartialEq, const N: usize> PartialEq for Chunked<T, N> {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.chunks == other.chunks
    }
}

/// The layer `with` holds or seals a place for.
fn used_for(with: &Use) -> Option<&proto::StoredLayerName> {
    match with {
        Use::Held(held) => held.layer.as_ref(),
        Use::Sealed(sealed) => sealed.layer.as_ref(),
        Use::Free(_) => None,
    }
}

/// A position as the index holds it: the state never lists anywhere near
/// four thousand million places.
fn position_of(position: usize) -> u32 {
    u32::try_from(position).expect("fewer places than u32 counts")
}

/// The same places in the same order; what is worked out beside them and
/// what was touched are no part of it.
impl PartialEq for Places {
    fn eq(&self, other: &Self) -> bool {
        self.all == other.all
    }
}

impl std::fmt::Debug for Places {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_list().entries(self.all.iter()).finish()
    }
}
