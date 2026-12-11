//! The pool's places as a node holds them: the state's list of places,
//! each known by its position, with where each place is first listed beside
//! it, so that "the place listed at" is found without a walk. A place
//! listed twice keeps both positions; the first listed is the one that
//! counts.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rpds::RedBlackTreeMapSync;

use super::kinds::Feeds;
use super::listed::{Beside, Listed, Listing};
use super::table::{Field, untallied};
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

/// How many of a chunk's slots are held as a short list before the chunk
/// is held as a whole array: a few places far apart cost a few entries, not
/// a 4 KiB array each.
const FEW: usize = 64;

/// The first positions in one chunk of a volume's grid, each stored one
/// more than the position (0: none): a sorted list of the slots taken while
/// few are, and the whole array past [`FEW`].
#[derive(Clone)]
enum Chunk {
    Few(Arc<[(u16, u32)]>),
    Many(Arc<[u32; SLOTS]>),
}

impl Default for Chunk {
    fn default() -> Self {
        Self::Few(Arc::from(Vec::new()))
    }
}

impl Chunk {
    /// What slot `within` holds; 0 when it holds none.
    fn get(&self, within: usize) -> u32 {
        match self {
            Self::Few(taken) => u16::try_from(within)
                .ok()
                .and_then(|within| {
                    taken
                        .binary_search_by_key(&within, |(slot, _)| *slot)
                        .ok()
                        .and_then(|at| taken.get(at))
                })
                .map_or(0, |(_, stored)| *stored),
            Self::Many(slots) => slots.get(within).copied().unwrap_or(0),
        }
    }

    /// Slot `within` made to hold `stored`; the list becomes the whole array
    /// once it holds more than [`FEW`].
    fn set(&mut self, within: usize, stored: u32) {
        match self {
            Self::Many(slots) => {
                if let Some(slot) = Arc::make_mut(slots).get_mut(within) {
                    *slot = stored;
                }
            }
            Self::Few(taken) => {
                let Ok(slot) = u16::try_from(within) else {
                    return;
                };
                let mut listed = taken.to_vec();
                match listed.binary_search_by_key(&slot, |(slot, _)| *slot) {
                    Ok(at) => listed[at].1 = stored,
                    Err(at) => listed.insert(at, (slot, stored)),
                }
                *self = if listed.len() > FEW {
                    let mut slots = [0; SLOTS];
                    for (slot, stored) in listed {
                        if let Some(held) = slots.get_mut(usize::from(slot)) {
                            *held = stored;
                        }
                    }
                    Self::Many(Arc::new(slots))
                } else {
                    Self::Few(Arc::from(listed))
                };
            }
        }
    }
}

/// Where each place is first listed: in a grid of chunks of slots for a
/// place at a multiple of 64 MiB listed first at a position that fits a
/// slot, and in a map for every other. Only the size depends on how the
/// places lie; [`Listed::first`] checks every answer against the row.
#[derive(Clone, Default)]
pub struct Firsts {
    grid: RedBlackTreeMapSync<String, RedBlackTreeMapSync<u64, Chunk>>,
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
            let stored = self.grid.get(on)?.get(&chunk)?.get(within);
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
                    chunks.insert_mut(chunk, Chunk::default());
                }
                if let Some(slots) = chunks.get_mut(&chunk) {
                    slots.set(within, stored);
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
type Slots = RedBlackTreeMapSync<u64, Chunk>;

/// A volume's places off the grid, by where they lie, made shared.
type Off = RedBlackTreeMapSync<u64, u64>;

/// One volume's first positions while a whole list is read.
#[derive(Default)]
struct Volume {
    grid: BTreeMap<u64, Chunk>,
    filling: Option<(u64, Chunk)>,
    off: BTreeMap<u64, u64>,
}

impl Volume {
    /// The slots of `chunk`, made the chunk being filled.
    fn slots(&mut self, chunk: u64) -> &mut Chunk {
        let filling = match self.filling.take() {
            Some((filled, slots)) if filled == chunk => (filled, slots),
            Some((filled, slots)) => {
                self.grid.insert(filled, slots);
                (chunk, self.grid.remove(&chunk).unwrap_or_default())
            }
            None => (chunk, self.grid.remove(&chunk).unwrap_or_default()),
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
                let slots = self.slots(chunk);
                if slots.get(within) == 0 {
                    slots.set(within, stored);
                }
            }
            (Some((chunk, within)), None) => {
                if self.slots(chunk).get(within) == 0 {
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
            grid.insert_mut(chunk, slots);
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

    fn keeps(before: &proto::Segment, after: &proto::Segment) -> bool {
        before.on == after.on && before.at == after.at
    }
}

impl Firsts {
    /// Makes the place at `at` of `on` look first listed at `position`,
    /// whatever row stands there: for the tests that hold
    /// [`Listed::first`] to its check of the row.
    #[cfg(test)]
    pub(crate) fn mislead(&mut self, on: &str, at: u64, position: u64) {
        let stored = position
            .checked_add(1)
            .and_then(|stored| u32::try_from(stored).ok());
        match (slot(at), stored) {
            (Some((chunk, within)), Some(stored))
                if self
                    .grid
                    .get(on)
                    .and_then(|chunks| chunks.get(&chunk))
                    .is_some() =>
            {
                if let Some(slots) = self
                    .grid
                    .get_mut(on)
                    .and_then(|chunks| chunks.get_mut(&chunk))
                {
                    slots.set(within, stored);
                }
            }
            _ => {
                if let Some(places) = self.off.get_mut(on) {
                    places.insert_mut(at, position);
                }
            }
        }
    }

    /// Makes the place at `at` of `on` look listed nowhere: for the tests
    /// that hold [`Listed::first`] to its check of an empty answer.
    #[cfg(all(test, debug_assertions))]
    pub(crate) fn forget(&mut self, on: &str, at: u64) {
        if let Some((chunk, within)) = slot(at)
            && let Some(slots) = self
                .grid
                .get_mut(on)
                .and_then(|chunks| chunks.get_mut(&chunk))
        {
            slots.set(within, 0);
        }
        if let Some(places) = self.off.get_mut(on) {
            places.remove_mut(&at);
        }
    }
}

impl Listed<PoolPlaces> {
    /// The first place listed at `at` of `on`, with its position. Every
    /// position the map of first places names is checked against its row:
    /// one that names another row is a fault of the map, said, and the place
    /// is then looked for in every row, so that no wrong row is ever given.
    pub fn first(&self, on: &str, at: u64) -> Option<(u64, &proto::Segment)> {
        let Some(position) = self.beside().first(on, at) else {
            debug_assert!(
                on_purpose() || !untallied(|| self.rows().any(|row| row.on == on && row.at == at)),
                "the map of where places are first listed has no place on {on} at {at}, which is listed"
            );
            return None;
        };
        match self.get(position) {
            Some(row) if row.on == on && row.at == at => Some((position, row)),
            named => {
                missed(on, at, position, named);
                self.positioned()
                    .find(|(_, row)| row.on == on && row.at == at)
            }
        }
    }
}

#[cfg(test)]
mod tests;

/// How many times this process found the map of where places are first
/// listed out of step with the rows, since it started.
static MISSED: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
thread_local! {
    static MISSED_HERE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static ON_PURPOSE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// How many times this process found the map of where places are first
/// listed naming a row that is not the place asked for: each time the
/// place was found by reading every row instead.
pub fn first_places_missed() -> u64 {
    MISSED.load(Ordering::Relaxed)
}

/// [`first_places_missed`] counted on this thread alone, for the tests that
/// put the map out of step on purpose while others run beside them.
#[cfg(test)]
pub(crate) fn missed_here() -> u64 {
    MISSED_HERE.get()
}

/// Lets this thread's map of first places be out of step until the guard is
/// dropped: for the tests that make it so on purpose. Anywhere else a build
/// with debug assertions stops at the first miss.
#[cfg(test)]
pub(crate) fn out_of_step_on_purpose() -> impl Drop {
    let before = ON_PURPOSE.replace(true);
    std::mem::DropGuard::new(before, |before| ON_PURPOSE.set(before))
}

#[cfg(test)]
fn on_purpose() -> bool {
    ON_PURPOSE.get()
}

#[cfg(not(test))]
fn on_purpose() -> bool {
    false
}

/// Notes that the map named `position` for the place on `on` at `at` and the
/// row there, `named`, is another: counted and logged in every build, and a
/// failure where debug assertions are on.
fn missed(on: &str, at: u64, position: u64, named: Option<&proto::Segment>) {
    MISSED.fetch_add(1, Ordering::Relaxed);
    #[cfg(test)]
    MISSED_HERE.set(MISSED_HERE.get() + 1);
    tracing::error!(
        on,
        at,
        position,
        named_on = named.map(|row| row.on.as_str()),
        named_at = named.map(|row| row.at),
        "the map of where places are first listed names another row: every place is read to find it"
    );
    debug_assert!(
        on_purpose(),
        "the map of where places are first listed names the row at {position} for the place on {on} at {at}"
    );
}
