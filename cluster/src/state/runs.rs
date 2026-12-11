//! From rules 5, the pool's places held and sealed as runs: each row a run
//! of places side by side on one pool volume with one use, under the pool
//! volume and the place it starts at. A free place is in no run, so a grant
//! splits nothing but the gap it lands in, a give-back takes places out of
//! a run, and runs of one use that come to touch are joined into one.

use super::derived::Derived;
use super::kinds::Feeds;
use super::places::LayerKey;
use super::table::{Field, Kind, Table};
use crate::apply::SEGMENT;
use crate::proto;
use proto::place_run::Use;

/// The runs of places, by pool volume and the place each starts at.
pub struct PlaceRuns;

crate::index!(
    /// The runs held or sealed for each layer.
    pub RunByLayer on PlaceRuns: LayerKey = |run| layer_of(run).map(LayerKey::of)
);
crate::index!(
    /// The runs each worker holds, by worker and the layer it holds them
    /// for, if it names one.
    pub RunByHolder on PlaceRuns: (String, Option<LayerKey>) = |run| match &run.r#use {
        Some(Use::Held(held)) => Some((held.by.clone(), held.layer.as_ref().map(LayerKey::of))),
        _ => None,
    }
);
crate::indexes!(
    /// The runs' indexes.
    pub RunIndexes for PlaceRuns { RunByLayer, RunByHolder }
);

impl Field for PlaceRuns {
    const FIELD: &'static str = "place_runs";
    type Key = (String, u64);
    type Row = proto::PlaceRun;
}

impl Kind for PlaceRuns {
    type Indexes = RunIndexes;

    fn key(run: &proto::PlaceRun) -> (String, u64) {
        (run.on.clone(), run.start)
    }

    const KEY_ORDERED: bool = true;
}

/// Whether a place is held or sealed, as the places taken on a pool volume
/// are counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Taking {
    Held,
    Sealed,
}

/// A run counts its places as taken on its pool volume, held or sealed.
impl Feeds for PlaceRuns {
    fn feed(derived: &mut Derived, before: Option<&Self::Row>, after: Option<&Self::Row>) {
        if let Some((taken, places)) = after.and_then(taken_by) {
            derived.places.add_by(taken, places);
        }
        if let Some((taken, places)) = before.and_then(taken_by) {
            derived.places.take_by(&taken, places);
        }
    }
}

/// What a run counts as taken: its pool volume and use, and how many places.
fn taken_by(run: &proto::PlaceRun) -> Option<((String, Taking), u64)> {
    let taking = match run.r#use.as_ref()? {
        Use::Held(_) => Taking::Held,
        Use::Sealed(_) => Taking::Sealed,
    };
    Some(((run.on.clone(), taking), run.places))
}

/// The layer a run is held or sealed for, if it names one.
pub fn layer_of(run: &proto::PlaceRun) -> Option<&proto::StoredLayerName> {
    match run.r#use.as_ref()? {
        Use::Held(held) => held.layer.as_ref(),
        Use::Sealed(sealed) => sealed.layer.as_ref(),
    }
}

/// Where a run ends: the place after its last one.
pub fn end_of(run: &proto::PlaceRun) -> u64 {
    run.start.saturating_add(run.places.saturating_mul(SEGMENT))
}

/// Whether `run` holds the place at `at` of `on`.
pub fn covers(run: &proto::PlaceRun, on: &str, at: u64) -> bool {
    run.on == on
        && at >= run.start
        && (at - run.start).is_multiple_of(SEGMENT)
        && (at - run.start) / SEGMENT < run.places
}

/// The run that holds the place at `at` of `on`: the last run starting at or
/// before it in step with it, read back from `at`.
pub fn covering<'a>(runs: &'a Table<PlaceRuns>, on: &str, at: u64) -> Option<&'a proto::PlaceRun> {
    runs.scan((String::from(on), 0)..=(String::from(on), at))
        .rev()
        .find(|run| (at - run.start).is_multiple_of(SEGMENT))
        .filter(|run| covers(run, on, at))
}

/// Each place of `run`, as the list of places writes one.
pub fn places_of(run: &proto::PlaceRun) -> impl Iterator<Item = proto::Segment> + '_ {
    (0..run.places).map(move |place| proto::Segment {
        on: run.on.clone(),
        at: run.start + place * SEGMENT,
        r#use: run.r#use.clone().map(segment_use),
    })
}

/// A run's use as a place's.
pub fn segment_use(made: Use) -> proto::segment::Use {
    match made {
        Use::Held(held) => proto::segment::Use::Held(held),
        Use::Sealed(sealed) => proto::segment::Use::Sealed(sealed),
    }
}

/// A place's use as a run's; a free place has none.
pub fn run_use(used: &proto::segment::Use) -> Option<Use> {
    match used {
        proto::segment::Use::Held(held) => Some(Use::Held(held.clone())),
        proto::segment::Use::Sealed(sealed) => Some(Use::Sealed(sealed.clone())),
        proto::segment::Use::Free(_) => None,
    }
}

#[cfg(test)]
mod tests;
