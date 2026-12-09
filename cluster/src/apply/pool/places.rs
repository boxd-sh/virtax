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

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rpds::{RedBlackTreeMapSync, VectorSync};

use super::{layer_of, proto};
use proto::segment::Use;

/// The pool's places in position order, where each is and which places
/// each layer has, and the positions written since they were last taken
/// ([`Places::take_touched`]).
#[derive(Clone, Default)]
pub struct Places {
    all: VectorSync<proto::Segment>,
    touched: BTreeSet<u32>,
    index: Index,
}

/// Places at multiples of this size of their pool volume are found in a
/// vector by their `at` over it; others in a map of their own.
const GRID: u64 = super::super::SEGMENT;

/// The most places of a pool volume found by the vector: past it (a pool
/// volume of a PiB at 64 MiB) a place is found in the map.
const GRID_MOST: u64 = 1 << 24;

/// No place there.
const NONE: u32 = u32::MAX;

/// A layer as the index orders it.
type LayerKey = (u8, String);

fn key(layer: &proto::StoredLayerName) -> LayerKey {
    use proto::stored_layer_name::Name;
    match &layer.name {
        Some(Name::Disk(name)) => (1, name.clone()),
        Some(Name::Memory(name)) => (2, name.clone()),
        Some(Name::State(point)) => (3, point.clone()),
        None => (0, String::new()),
    }
}

/// Where the places of one pool volume are, by `at`, and how many are held
/// and sealed.
#[derive(Clone, Default, PartialEq)]
struct Volume {
    /// The first place at each multiple of [`GRID`], by `at / GRID`.
    grid: VectorSync<u32>,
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
                while self.grid.len() <= slot {
                    self.grid.push_back_mut(NONE);
                }
                self.grid.set_mut(slot, position);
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
    (at % GRID == 0 && at / GRID < GRID_MOST).then(|| (at / GRID) as usize)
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
    fn built(all: &VectorSync<proto::Segment>) -> Self {
        let mut index = Self::default();
        let mut layers: BTreeMap<LayerKey, (proto::StoredLayerName, Vec<u32>)> = BTreeMap::new();
        for (position, segment) in all.iter().enumerate() {
            let position = position_of(position);
            let volume = index.volumes.entry(segment.on.clone()).or_default();
            if !volume.note(segment.at, position) {
                index.named_again = true;
            }
            volume.count(segment.r#use.as_ref(), 1);
            if let Some(layer) = layer_of(segment) {
                layers
                    .entry(key(layer))
                    .or_insert_with(|| (layer.clone(), Vec::new()))
                    .1
                    .push(position);
            }
        }
        for (key, (layer, positions)) in layers {
            index.layers.insert_mut(key, (layer, Arc::new(positions)));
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
        let mut all = VectorSync::new_sync();
        for segment in segments {
            all.push_back_mut(segment);
        }
        let index = Index::built(&all);
        Self {
            all,
            touched: BTreeSet::new(),
            index,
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
    pub(super) fn layers(
        &self,
    ) -> impl Iterator<Item = (&proto::StoredLayerName, &Arc<Vec<u32>>)> {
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
        self.index.changed(
            position_of(position),
            &changed.on,
            was.as_ref(),
            changed.r#use.as_ref(),
        );
        self.all.set_mut(position, changed);
        self.touched.insert(position_of(position));
    }

    /// Appends `segment` as the last place, which is touched.
    pub(super) fn push(&mut self, segment: proto::Segment) {
        let position = position_of(self.all.len());
        self.index.listed(position, &segment);
        self.all.push_back_mut(segment);
        self.touched.insert(position);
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
