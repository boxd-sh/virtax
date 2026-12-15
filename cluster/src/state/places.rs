//! The pool's places as a node holds them: the state's list of places,
//! each known by its position, with where each place is first listed beside
//! it, so that "the place listed at" is found without a walk. A place
//! listed twice keeps both positions; the first listed is the one that
//! counts.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rpds::{RedBlackTreeMapSync, RedBlackTreeSetSync};

use super::derived::PlaceTaken;
use super::kinds::Feeds;
use super::listed::{Beside, Listed, Listing};
use super::table::{Field, untallied};
use crate::proto;
use crate::proto::segment::Use;

/// The pool's places, as the agreed state lists them, each known by its
/// position.
pub struct PoolPlaces;

impl Field for PoolPlaces {
    const FIELD: &'static str = "segments";
    type Key = u64;
    type Row = proto::Segment;
}

/// A place held or sealed counts on its pool volume, by its use and by the
/// chunk of the grid it lies in, each listing once. A free place counts
/// nowhere: the agreed state's runs hold none, so a state read back has
/// none to count, and a live state counts as it does.
impl Feeds for PoolPlaces {
    fn feed(derived: &mut super::Derived, before: Option<&Self::Row>, after: Option<&Self::Row>) {
        let same_place =
            matches!((before, after), (Some(before), Some(after)) if before.on == after.on);
        let taken = |place: &proto::Segment| match place.r#use {
            Some(Use::Held(_)) => Some(PlaceTaken::Held),
            Some(Use::Sealed(_)) => Some(PlaceTaken::Sealed),
            Some(Use::Free(_)) | None => None,
        };
        let taken_at = |place: Option<&proto::Segment>| {
            place.and_then(|place| taken(place).map(|taken| (place.at, taken)))
        };
        if same_place && taken_at(before) == taken_at(after) {
            return;
        }
        let used = |place: Option<&proto::Segment>| {
            place.and_then(|place| taken(place).map(|taken| (place.on.clone(), place.at, taken)))
        };
        let (gone, made) = (used(before), used(after));
        derived.pool_volumes.moved(
            gone.as_ref().map(|(on, _, _)| on.clone()),
            made.as_ref().map(|(on, _, _)| on.clone()),
        );
        derived.pool_uses.moved(
            gone.clone().map(|(on, _, taken)| (on, taken)),
            made.clone().map(|(on, _, taken)| (on, taken)),
        );
        derived.pool_chunks.moved(
            gone.map(|(on, at, _)| (on, at / CHUNK)),
            made.map(|(on, at, _)| (on, at / CHUNK)),
        );
    }
}

impl Listing for PoolPlaces {
    type Beside = Firsts;
    type Indexes = PlaceIndexes;
}

/// A layer a place is held or sealed for, ordered so that an index can find
/// its places: the name of a disk, memory or state layer, or a layer named
/// without a name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum LayerKey {
    Unnamed,
    Disk(String),
    Memory(String),
    State(String),
}

impl LayerKey {
    pub fn of(layer: &proto::StoredLayerName) -> Self {
        use proto::stored_layer_name::Name;
        match &layer.name {
            None => Self::Unnamed,
            Some(Name::Disk(name)) => Self::Disk(name.clone()),
            Some(Name::Memory(name)) => Self::Memory(name.clone()),
            Some(Name::State(point)) => Self::State(point.clone()),
        }
    }
}

/// The layer a place is held or sealed for; none for a free place, or one
/// held or sealed for no layer.
fn layer_of(place: &proto::Segment) -> Option<&proto::StoredLayerName> {
    match place.r#use.as_ref()? {
        Use::Held(held) => held.layer.as_ref(),
        Use::Sealed(sealed) => sealed.layer.as_ref(),
        Use::Free(_) => None,
    }
}

crate::index!(
    /// The places held or sealed for each layer.
    pub ByLayer on PoolPlaces: LayerKey = |place| layer_of(place).map(LayerKey::of)
);
crate::index!(
    /// The places each worker holds, by worker and the layer it holds them
    /// for, if it names one.
    pub ByHolder on PoolPlaces: (String, Option<LayerKey>) = |place| match &place.r#use {
        Some(Use::Held(held)) => Some((held.by.clone(), held.layer.as_ref().map(LayerKey::of))),
        _ => None,
    }
);
crate::indexes!(
    /// The pool's places' indexes: only places held or sealed are in them.
    pub PlaceIndexes for PoolPlaces { ByLayer, ByHolder }
);

/// The pool's places as a node holds them.
pub type Places = Listed<PoolPlaces>;

/// Places on a pool volume's grid of 64 MiB lie at a multiple of it; their
/// first positions are held in slots of a chunk, the rest in a map.
const GRID: u64 = 64 << 20;
const SLOTS: usize = 1024;

/// How much of a pool volume one chunk of the grid's slots covers: the
/// places in it are counted by their use, so that how many are taken in a
/// stretch is the sum of the chunks it covers and the places at its edges.
pub const CHUNK: u64 = GRID * SLOTS as u64;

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

    /// Every slot taken, with what it holds, in slot order.
    fn taken(&self) -> Box<dyn Iterator<Item = (u64, u32)> + '_> {
        match self {
            Self::Few(taken) => Box::new(
                taken
                    .iter()
                    .map(|(slot, stored)| (u64::from(*slot), *stored)),
            ),
            Self::Many(slots) => Box::new(
                (0..)
                    .zip(slots.iter())
                    .filter(|(_, stored)| **stored != 0)
                    .map(|(slot, stored)| (slot, *stored)),
            ),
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
    /// How many listings name a place listed before them.
    again: u64,
    /// Every later listing of a place listed before it: (volume, at,
    /// position).
    relisted: RedBlackTreeSetSync<(String, u64, u64)>,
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
            self.relisted.insert_mut((String::from(on), at, position));
            self.again += 1;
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

impl Firsts {
    /// The positions of every place listed on `on` from `from` up to `to`,
    /// each listing once, in no set order: the slots of the grid in that
    /// range read, so a range within a chunk or two reads at most their
    /// slots.
    /// The positions of every listing of the place at `at` of `on`: where
    /// it is first listed, then each later listing.
    fn listed_at(&self, on: &str, at: u64) -> Vec<u64> {
        self.first(on, at)
            .into_iter()
            .chain(
                self.relisted
                    .range((String::from(on), at, 0)..=(String::from(on), at, u64::MAX))
                    .map(|(_, _, position)| *position),
            )
            .collect()
    }

    fn listed_in(&self, on: &str, from: u64, to: u64) -> Vec<u64> {
        let mut positions = Vec::new();
        if from >= to {
            return positions;
        }
        if let Some(chunks) = self.grid.get(on) {
            for (chunk, slots) in chunks.range(from / CHUNK..=(to - 1) / CHUNK) {
                for (within, stored) in slots.taken() {
                    let at = chunk
                        .checked_mul(SLOTS as u64)
                        .and_then(|first| first.checked_add(within))
                        .and_then(|slot| slot.checked_mul(GRID));
                    if let (Some(at), Some(position)) = (at, stored.checked_sub(1))
                        && (from..to).contains(&at)
                    {
                        positions.push(u64::from(position));
                    }
                }
            }
        }
        if let Some(places) = self.off.get(on) {
            positions.extend(places.range(from..to).map(|(_, position)| *position));
        }
        positions.extend(
            self.relisted
                .range((String::from(on), from, 0)..(String::from(on), to, 0))
                .map(|(_, _, position)| *position),
        );
        positions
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
    /// Every later listing of a place listed before: (at, position).
    again: Vec<(u64, u64)>,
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

    /// Notes `position` for the place at `at` unless it is listed before,
    /// and as a later listing of it when it is.
    fn note(&mut self, at: u64, position: u64) {
        let stored = position
            .checked_add(1)
            .and_then(|stored| u32::try_from(stored).ok());
        if self.off.contains_key(&at) {
            self.again.push((at, position));
            return;
        }
        match (slot(at), stored) {
            (Some((chunk, within)), Some(stored)) => {
                let slots = self.slots(chunk);
                match slots.get(within) {
                    0 => slots.set(within, stored),
                    _ => self.again.push((at, position)),
                }
            }
            (Some((chunk, within)), None) => match self.slots(chunk).get(within) {
                0 => {
                    self.off.insert(at, position);
                }
                _ => self.again.push((at, position)),
            },
            (None, _) => {
                self.off.insert(at, position);
            }
        }
    }

    fn shared(mut self) -> (Slots, Off, Vec<(u64, u64)>) {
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
        (grid, off, self.again)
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
            let (grid, off, again) = volume.shared();
            for (at, position) in again {
                firsts.relisted.insert_mut((on.clone(), at, position));
                firsts.again += 1;
            }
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
    /// Every listing of the place at `at` of `on`, with its position: the
    /// first, then each later one.
    pub fn listed_at<'s>(
        &'s self,
        on: &str,
        at: u64,
    ) -> impl Iterator<Item = (u64, &'s proto::Segment)> + use<'s> {
        self.beside()
            .listed_at(on, at)
            .into_iter()
            .filter_map(|position| self.get(position).map(|place| (position, place)))
    }

    /// Every place listed on `on` from `from` up to `to`, each listing once,
    /// with its position, in no set order.
    pub fn listed_in<'s>(
        &'s self,
        on: &str,
        from: u64,
        to: u64,
    ) -> impl Iterator<Item = (u64, &'s proto::Segment)> + use<'s> {
        self.beside()
            .listed_in(on, from, to)
            .into_iter()
            .filter_map(|position| self.get(position).map(|place| (position, place)))
    }

    /// The first place listed at `at` of `on`, with its position. Every
    /// position the map of first places names is checked against its row:
    /// one that names another row is a fault of the map, said, and the place
    /// is then looked for in every row, so that no wrong row is ever given.
    /// [`Listed::first`], checked against its row the same way, but saying
    /// and counting no miss: for what a write keeps beside the places after
    /// the write's own lookup has said any miss of the map.
    pub(crate) fn first_quietly(&self, on: &str, at: u64) -> Option<(u64, &proto::Segment)> {
        let position = self.beside().first(on, at)?;
        match self.get(position) {
            Some(row) if row.on == on && row.at == at => Some(
                self.listed_before(on, at, position)
                    .unwrap_or((position, row)),
            ),
            _ => self
                .positioned()
                .find(|(_, row)| row.on == on && row.at == at),
        }
    }

    pub fn first(&self, on: &str, at: u64) -> Option<(u64, &proto::Segment)> {
        let Some(position) = self.beside().first(on, at) else {
            debug_assert!(
                on_purpose() || !untallied(|| self.rows().any(|row| row.on == on && row.at == at)),
                "the map of where places are first listed has no place on {on} at {at}, which is listed"
            );
            return None;
        };
        match self.get(position) {
            Some(row) if row.on == on && row.at == at => match self.listed_before(on, at, position)
            {
                Some(earlier) => {
                    missed(on, at, position, Some(row));
                    Some(earlier)
                }
                None => Some((position, row)),
            },
            named => {
                missed(on, at, position, named);
                self.positioned()
                    .find(|(_, row)| row.on == on && row.at == at)
            }
        }
    }
}

impl Listed<PoolPlaces> {
    /// Where the place at `at` of `on` is listed before `position`, when
    /// any listing names a place listed before it: never in a state the
    /// writes made, which list a place once, so read only then.
    fn listed_before(&self, on: &str, at: u64, position: u64) -> Option<(u64, &proto::Segment)> {
        if self.beside().again == 0 {
            return None;
        }
        self.positioned()
            .take(usize::try_from(position).unwrap_or(usize::MAX))
            .find(|(_, row)| row.on == on && row.at == at)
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
    crate::raft::metrics::places_first_missed();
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
