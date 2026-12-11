//! The pool's places as a node holds them: the state's list of places,
//! each known by its position, with where each place is first listed beside
//! it, so that "the place listed at" is found without a walk. A place
//! listed twice keeps both positions; the first listed is the one that
//! counts.

use std::collections::BTreeMap;
use std::sync::Arc;

use rpds::RedBlackTreeMapSync;

use super::kinds::Feeds;
use super::listed::{Beside, Listed, Listing};
use super::table::Field;
use crate::proto;

/// The pool's places, as the agreed state lists them, each known by its
/// position.
pub struct PoolPlaces;

impl Field for PoolPlaces {
    const FIELD: &'static str = "segments";
    type Key = u64;
    type Row = proto::Segment;
}

impl Feeds for PoolPlaces {}

impl Listing for PoolPlaces {
    type Beside = Firsts;
}

/// The pool's places as a node holds them.
pub type Places = Listed<PoolPlaces>;

/// Places on a pool volume's grid of 64 MiB lie at a multiple of it; their
/// first positions are held in slots of a chunk, the rest in a map.
const GRID: u64 = 64 << 20;
const SLOTS: usize = 1024;

/// Where each place is first listed: in a grid of slots for a place at a
/// multiple of 64 MiB listed first at a position that fits a slot, and in a
/// map for every other. Only the size depends on how many lie on the grid.
#[derive(Clone, Default)]
pub struct Firsts {
    grid: RedBlackTreeMapSync<String, RedBlackTreeMapSync<u64, Arc<[u32; SLOTS]>>>,
    off: RedBlackTreeMapSync<String, RedBlackTreeMapSync<u64, u64>>,
}

/// The chunk of a place on the grid and its slot in it.
fn slot(at: u64) -> Option<(u64, usize)> {
    if !at.is_multiple_of(GRID) {
        return None;
    }
    let slot = at / GRID;
    let within = usize::try_from(slot % SLOTS as u64).ok()?;
    Some((slot / SLOTS as u64, within))
}

impl Firsts {
    fn first(&self, on: &str, at: u64) -> Option<u64> {
        let gridded = slot(at).and_then(|(chunk, within)| {
            let stored = self.grid.get(on)?.get(&chunk)?[within];
            stored.checked_sub(1).map(u64::from)
        });
        gridded.or_else(|| self.off.get(on)?.get(&at).copied())
    }

    /// Notes `position` as where the place at `at` of `on` is listed, unless
    /// it is listed before.
    fn note(&mut self, on: &str, at: u64, position: u64) {
        if self.first(on, at).is_some() {
            return;
        }
        let stored = position
            .checked_add(1)
            .and_then(|stored| u32::try_from(stored).ok());
        match (slot(at), stored) {
            (Some((chunk, within)), Some(stored)) => {
                if self.grid.get(on).is_none() {
                    self.grid
                        .insert_mut(String::from(on), RedBlackTreeMapSync::new_sync());
                }
                let Some(chunks) = self.grid.get_mut(on) else {
                    return;
                };
                if chunks.get(&chunk).is_none() {
                    chunks.insert_mut(chunk, Arc::new([0; SLOTS]));
                }
                if let Some(slots) = chunks.get_mut(&chunk) {
                    Arc::make_mut(slots)[within] = stored;
                }
            }
            (None, _) | (_, None) => {
                if self.off.get(on).is_none() {
                    self.off
                        .insert_mut(String::from(on), RedBlackTreeMapSync::new_sync());
                }
                if let Some(places) = self.off.get_mut(on) {
                    places.insert_mut(at, position);
                }
            }
        }
    }
}

/// Where each place is first listed, gathered in plain maps while a whole
/// list is read and made shared once at its end: the volumes numbered as
/// they are first seen and the last one remembered, and the chunk of slots
/// being filled kept at hand, so that a row costs no lookup by a volume's
/// name nor, while rows stay in one chunk, by its chunk.
#[derive(Default)]
pub struct Gathering {
    volumes: Vec<(String, Volume)>,
    last: usize,
}

/// A volume's chunks of slots, made shared.
type Slots = RedBlackTreeMapSync<u64, Arc<[u32; SLOTS]>>;

/// A volume's places off the grid, by where they lie, made shared.
type Off = RedBlackTreeMapSync<u64, u64>;

/// One volume's first positions while a whole list is read.
#[derive(Default)]
struct Volume {
    grid: BTreeMap<u64, Box<[u32; SLOTS]>>,
    filling: Option<(u64, Box<[u32; SLOTS]>)>,
    off: BTreeMap<u64, u64>,
}

impl Volume {
    /// The slots of `chunk`, made the chunk being filled.
    fn slots(&mut self, chunk: u64) -> &mut [u32; SLOTS] {
        let filling = match self.filling.take() {
            Some((filled, slots)) if filled == chunk => (filled, slots),
            Some((filled, slots)) => {
                self.grid.insert(filled, slots);
                let slots = self
                    .grid
                    .remove(&chunk)
                    .unwrap_or_else(|| Box::new([0; SLOTS]));
                (chunk, slots)
            }
            None => {
                let slots = self
                    .grid
                    .remove(&chunk)
                    .unwrap_or_else(|| Box::new([0; SLOTS]));
                (chunk, slots)
            }
        };
        &mut self.filling.insert(filling).1
    }

    fn note(&mut self, at: u64, position: u64) {
        let stored = position
            .checked_add(1)
            .and_then(|stored| u32::try_from(stored).ok());
        if self.off.contains_key(&at) {
            return;
        }
        match (slot(at), stored) {
            (Some((chunk, within)), Some(stored)) => {
                let slot = &mut self.slots(chunk)[within];
                if *slot == 0 {
                    *slot = stored;
                }
            }
            (Some((chunk, within)), None) => {
                if self.slots(chunk)[within] == 0 {
                    self.off.insert(at, position);
                }
            }
            (None, _) => {
                self.off.insert(at, position);
            }
        }
    }

    fn shared(mut self) -> (Slots, Off) {
        if let Some((chunk, slots)) = self.filling.take() {
            self.grid.insert(chunk, slots);
        }
        let mut grid = RedBlackTreeMapSync::new_sync();
        for (chunk, slots) in self.grid {
            grid.insert_mut(chunk, Arc::from(slots));
        }
        let mut off = RedBlackTreeMapSync::new_sync();
        for (at, position) in self.off {
            off.insert_mut(at, position);
        }
        (grid, off)
    }
}

impl Gathering {
    fn note(&mut self, on: &str, at: u64, position: u64) {
        let known = self
            .volumes
            .get(self.last)
            .is_some_and(|(name, _)| name == on);
        if !known {
            self.last = match self.volumes.iter().position(|(name, _)| name == on) {
                Some(at) => at,
                None => {
                    self.volumes.push((String::from(on), Volume::default()));
                    self.volumes.len() - 1
                }
            };
        }
        if let Some((_, volume)) = self.volumes.get_mut(self.last) {
            volume.note(at, position);
        }
    }

    fn shared(self) -> Firsts {
        let mut firsts = Firsts::default();
        for (on, volume) in self.volumes {
            let (grid, off) = volume.shared();
            if !grid.is_empty() {
                firsts.grid.insert_mut(on.clone(), grid);
            }
            if !off.is_empty() {
                firsts.off.insert_mut(on, off);
            }
        }
        firsts
    }
}

impl Beside<proto::Segment> for Firsts {
    type Gathering = Gathering;

    fn gather(gathering: &mut Gathering, row: &proto::Segment, position: u64) {
        gathering.note(&row.on, row.at, position);
    }

    fn gathered(gathering: Gathering) -> Self {
        gathering.shared()
    }

    fn listed(&mut self, row: &proto::Segment, position: u64) {
        self.note(&row.on, row.at, position);
    }
}

impl Listed<PoolPlaces> {
    /// The first place listed at `at` of `on`, with its position.
    pub fn first(&self, on: &str, at: u64) -> Option<(u64, &proto::Segment)> {
        let position = self.beside().first(on, at)?;
        self.get(position).map(|row| (position, row))
    }
}

#[cfg(test)]
mod tests;
