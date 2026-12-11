//! The one way to the pool's places: every read and write of the state's
//! segments outside this module goes through the calls here.
//!
//! The order of the places is part of the agreed state, and so of every
//! state encoded: a place is listed where it was first named (a grant or a
//! whole that names a place not listed yet lists it last), it never moves
//! and is never taken out, and only its use (held, sealed or free) changes.
//! Every list these calls give is in that order, its position order; none
//! comes from the order of a map.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::proto;
use super::runs::by_runs;
use crate::state::places::{ByHolder, ByLayer, LayerKey};
use crate::state::runs::{covering, places_of};
use crate::state::{PlaceRuns, Places, RunByHolder, RunByLayer, State, Table};
use proto::segment::{Held, Use};

/// The pool's places as a state holds them: below rules 5 the list of
/// places, from rules 5 the runs of places taken. Each place it gives is
/// one of the list, or made from a run as the list would hold it.
#[derive(Clone, Copy)]
pub enum Segments<'a> {
    Listed(&'a Places),
    Runs(&'a Table<PlaceRuns>),
}

/// How many places of a pool volume are held and sealed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub held: u64,
    pub sealed: u64,
}

type Each<'a, T> = Box<dyn Iterator<Item = T> + 'a>;

impl<'a> Segments<'a> {
    pub(crate) fn of(places: &'a Places) -> Self {
        Self::Listed(places)
    }

    pub(crate) fn by_runs(runs: &'a Table<PlaceRuns>) -> Self {
        Self::Runs(runs)
    }

    /// The list of places, below rules 5.
    pub fn listed(self) -> Option<&'a Places> {
        match self {
            Self::Listed(places) => Some(places),
            Self::Runs(_) => None,
        }
    }

    /// Every run, from rules 5, in key order: a walk of every run.
    fn runs(self) -> Each<'a, &'a proto::PlaceRun> {
        match self {
            Self::Listed(_) => Box::new(std::iter::empty()),
            Self::Runs(runs) => Box::new(runs.scan(..)),
        }
    }

    /// How many places are listed; from rules 5, how many are taken.
    pub fn len(self) -> u64 {
        match self {
            Self::Listed(places) => places.listed(),
            Self::Runs(_) => self.runs().map(|run| run.places).sum(),
        }
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Every place, in position order (from rules 5, in the order of the
    /// volumes and the places, the taken ones alone): a walk of every place.
    pub fn iter(self) -> Each<'a, Cow<'a, proto::Segment>> {
        match self {
            Self::Listed(places) => Box::new(places.rows().map(Cow::Borrowed)),
            Self::Runs(runs) => Box::new(runs.scan(..).flat_map(places_of).map(Cow::Owned)),
        }
    }

    /// The places held or sealed for `layer`, with their positions, in
    /// position order: below rules 5 alone, as only the list has positions.
    pub fn on_layer(self, layer: &proto::StoredLayerName) -> Each<'a, (u64, &'a proto::Segment)> {
        match self {
            Self::Listed(places) => Box::new(places.on::<ByLayer>(&LayerKey::of(layer))),
            Self::Runs(_) => Box::new(std::iter::empty()),
        }
    }

    /// The places `by` holds for `layer` (or for no layer), with their
    /// positions, in position order: below rules 5 alone.
    pub fn held_by_any(
        self,
        by: &str,
        layer: Option<&proto::StoredLayerName>,
    ) -> Each<'a, (u64, &'a proto::Segment)> {
        match self {
            Self::Listed(places) => {
                Box::new(places.on::<ByHolder>(&(String::from(by), layer.map(LayerKey::of))))
            }
            Self::Runs(_) => Box::new(std::iter::empty()),
        }
    }

    /// Every place `by` holds, for any layer or none, with its position, in
    /// the order of the layers and then of the positions: below rules 5
    /// alone.
    pub fn held_by_holder(self, by: &str) -> Each<'a, (u64, &'a proto::Segment)> {
        let Self::Listed(places) = self else {
            return Box::new(std::iter::empty());
        };
        let holder = String::from(by);
        Box::new(
            places
                .within::<ByHolder>((String::from(by), None)..)
                .take_while(move |(_, segment)| {
                    matches!(&segment.r#use, Some(Use::Held(held)) if held.by == holder)
                }),
        )
    }

    /// Every layer some place is held or sealed for, in the index's order:
    /// a walk of the layers, not of the places: below rules 5 alone.
    pub fn layers(self) -> Each<'a, &'a LayerKey> {
        match self {
            Self::Listed(places) => Box::new(places.values::<ByLayer>()),
            Self::Runs(_) => Box::new(std::iter::empty()),
        }
    }

    /// The places held or sealed for the layer `layer` names, with their
    /// positions, in position order: below rules 5 alone.
    pub fn on_key(self, layer: &LayerKey) -> Each<'a, (u64, &'a proto::Segment)> {
        match self {
            Self::Listed(places) => Box::new(places.on::<ByLayer>(layer)),
            Self::Runs(_) => Box::new(std::iter::empty()),
        }
    }

    /// The places as they are held, for the tests that hold their indexes
    /// against a scan.
    #[cfg(test)]
    pub(crate) fn held(self) -> &'a Places {
        self.listed().expect("the places are listed below rules 5")
    }

    /// Every place listed with its position, in position order: below rules
    /// 5 alone.
    pub fn positioned(self) -> Each<'a, (u64, &'a proto::Segment)> {
        match self {
            Self::Listed(places) => Box::new(places.positioned()),
            Self::Runs(_) => Box::new(std::iter::empty()),
        }
    }

    /// The place at `position`: below rules 5 alone.
    pub fn get(self, position: u64) -> Option<&'a proto::Segment> {
        self.listed()?.get(position)
    }

    /// Where the place at `at` of `on` is first listed: below rules 5 alone.
    pub fn position(self, on: &str, at: u64) -> Option<u64> {
        self.listed()?.first(on, at).map(|(position, _)| position)
    }

    /// The place at `at` of pool volume `on`: the first listed there, or
    /// from rules 5 the place of the run that holds it.
    pub fn at(self, on: &str, at: u64) -> Option<Cow<'a, proto::Segment>> {
        match self {
            Self::Listed(places) => places.first(on, at).map(|(_, place)| Cow::Borrowed(place)),
            Self::Runs(runs) => covering(runs, on, at).map(|run| {
                Cow::Owned(proto::Segment {
                    on: String::from(on),
                    at,
                    r#use: run.r#use.clone().map(crate::state::runs::segment_use),
                })
            }),
        }
    }

    /// Whether any place is held or sealed for `layer`.
    pub fn has_layer(self, layer: &proto::StoredLayerName) -> bool {
        self.count_of(layer) > 0
    }

    /// How many places are held or sealed for `layer`.
    pub fn count_of(self, layer: &proto::StoredLayerName) -> usize {
        let count = match self {
            Self::Listed(places) => places.count::<ByLayer>(&LayerKey::of(layer)),
            Self::Runs(runs) => runs
                .on::<RunByLayer>(&LayerKey::of(layer))
                .map(|run| run.places)
                .sum(),
        };
        usize::try_from(count).unwrap_or(usize::MAX)
    }

    /// For each of `layers`, how many places are held or sealed for it: a
    /// table to look in, never to list.
    pub fn count_each(
        self,
        layers: &'a HashSet<proto::StoredLayerName>,
    ) -> std::collections::HashMap<&'a proto::StoredLayerName, u32> {
        layers
            .iter()
            .filter_map(|layer| {
                let count = self.count_of(layer);
                (count > 0).then(|| (layer, u32::try_from(count).unwrap_or(u32::MAX)))
            })
            .collect()
    }

    /// The places held for `layer`, by any worker, in position order, each
    /// with the worker's hold.
    pub fn held_for(
        self,
        layer: &proto::StoredLayerName,
    ) -> Each<'a, (Cow<'a, proto::Segment>, &'a Held)> {
        match self {
            Self::Listed(places) => Box::new(
                places
                    .on::<ByLayer>(&LayerKey::of(layer))
                    .filter_map(|(_, place)| match &place.r#use {
                        Some(Use::Held(held)) => Some((Cow::Borrowed(place), held)),
                        _ => None,
                    }),
            ),
            Self::Runs(runs) => {
                let met: Vec<&'a proto::PlaceRun> =
                    runs.on::<RunByLayer>(&LayerKey::of(layer)).collect();
                Box::new(met.into_iter().flat_map(|run| {
                    let held = match &run.r#use {
                        Some(proto::place_run::Use::Held(held)) => Some(held),
                        _ => None,
                    };
                    held.into_iter().flat_map(move |held| {
                        places_of(run).map(move |place| (Cow::Owned(place), held))
                    })
                }))
            }
        }
    }

    /// Whether any worker holds a place for `layer`.
    pub fn is_held(self, layer: &proto::StoredLayerName) -> bool {
        match self {
            Self::Listed(_) => self.held_for(layer).next().is_some(),
            Self::Runs(runs) => runs
                .on::<RunByLayer>(&LayerKey::of(layer))
                .any(|run| matches!(run.r#use, Some(proto::place_run::Use::Held(_)))),
        }
    }

    /// The places `by` holds for `layer`, in position order.
    pub fn held_by(
        self,
        by: &str,
        layer: &proto::StoredLayerName,
    ) -> Each<'a, Cow<'a, proto::Segment>> {
        let holder = (String::from(by), Some(LayerKey::of(layer)));
        match self {
            Self::Listed(places) => Box::new(
                places
                    .on::<ByHolder>(&holder)
                    .map(|(_, place)| Cow::Borrowed(place)),
            ),
            Self::Runs(runs) => {
                let met: Vec<&'a proto::PlaceRun> = runs.on::<RunByHolder>(&holder).collect();
                Box::new(met.into_iter().flat_map(places_of).map(Cow::Owned))
            }
        }
    }

    /// Whether `by` holds the place at `at` of `on` for `layer`.
    pub fn holds(
        self,
        on: &str,
        at: u64,
        by: &str,
        layer: Option<&proto::StoredLayerName>,
    ) -> bool {
        match self {
            Self::Listed(places) => places
                .on::<ByHolder>(&(String::from(by), layer.map(LayerKey::of)))
                .any(|(_, segment)| segment.on == on && segment.at == at),
            Self::Runs(runs) => covering(runs, on, at).is_some_and(|run| {
                matches!(
                    &run.r#use,
                    Some(proto::place_run::Use::Held(held))
                        if held.by == by && held.layer.as_ref() == layer
                )
            }),
        }
    }

    /// How many of the places of pool volume `on` from `from` up to `to` are
    /// held or sealed, each place listed counted.
    pub fn used_in(self, on: &str, from: u64, to: u64) -> usize {
        match self {
            Self::Listed(places) => places
                .rows()
                .filter(|segment| {
                    segment.on == on
                        && (from..to).contains(&segment.at)
                        && matches!(segment.r#use, Some(Use::Held(_) | Use::Sealed(_)))
                })
                .count(),
            Self::Runs(runs) => {
                let before = from
                    .checked_sub(1)
                    .and_then(|last| {
                        runs.scan((String::from(on), 0)..=(String::from(on), last))
                            .next_back()
                    })
                    .into_iter();
                before
                    .chain(runs.scan((String::from(on), from)..(String::from(on), to)))
                    .flat_map(places_of)
                    .filter(|place| (from..to).contains(&place.at))
                    .count()
            }
        }
    }

    /// Every place held or sealed, as (pool volume, at), in position order.
    pub fn taken(self) -> Each<'a, (&'a str, u64)> {
        match self {
            Self::Listed(places) => Box::new(
                places
                    .rows()
                    .filter(|segment| matches!(segment.r#use, Some(Use::Held(_) | Use::Sealed(_))))
                    .map(|segment| (segment.on.as_str(), segment.at)),
            ),
            Self::Runs(runs) => Box::new(runs.scan(..).flat_map(|run| {
                (0..run.places)
                    .map(move |place| (run.on.as_str(), run.start + place * crate::apply::SEGMENT))
            })),
        }
    }

    /// The pool volumes some place is listed on, by name.
    pub fn volumes(self) -> BTreeSet<&'a str> {
        match self {
            Self::Listed(places) => places.rows().map(|segment| segment.on.as_str()).collect(),
            Self::Runs(runs) => runs.scan(..).map(|run| run.on.as_str()).collect(),
        }
    }

    /// For each pool volume a place is listed on, by name, how many of its
    /// places are held and sealed.
    pub fn counts(self) -> BTreeMap<&'a str, Counts> {
        let mut counts: BTreeMap<&'a str, Counts> = BTreeMap::new();
        match self {
            Self::Listed(places) => {
                for segment in places.rows() {
                    let counted = counts.entry(segment.on.as_str()).or_default();
                    match segment.r#use {
                        Some(Use::Held(_)) => counted.held += 1,
                        Some(Use::Sealed(_)) => counted.sealed += 1,
                        Some(Use::Free(_)) | None => {}
                    }
                }
            }
            Self::Runs(runs) => {
                for run in runs.scan(..) {
                    let counted = counts.entry(run.on.as_str()).or_default();
                    match run.r#use {
                        Some(proto::place_run::Use::Held(_)) => counted.held += run.places,
                        Some(proto::place_run::Use::Sealed(_)) => counted.sealed += run.places,
                        None => {}
                    }
                }
            }
        }
        counts
    }
}

/// Every write of the pool's places, each through the state, which notes
/// it touched: a write finds the positions it changes, each judged by its
/// own place alone, and then gives each its new use.
impl State {
    /// Gives the place at `at` of `on` the use `held`: the first place listed
    /// there, or a new place listed last when none is.
    pub(crate) fn hold(&mut self, on: &str, at: u64, held: &Use) {
        if by_runs(self) {
            return self.hold_by_runs(on, at, held);
        }
        match self.segments().position(on, at) {
            Some(position) => self.use_place(position, Some(held.clone())),
            None => {
                self.list_place(proto::Segment {
                    on: String::from(on),
                    at,
                    r#use: Some(held.clone()),
                });
            }
        }
    }

    /// Seals for `layer` every place held for it.
    pub(crate) fn seal_layer(&mut self, layer: &proto::StoredLayerName) {
        if by_runs(self) {
            return self.seal_layer_by_runs(layer);
        }
        let held: Vec<u64> = self
            .segments()
            .on_layer(layer)
            .filter(|(_, segment)| matches!(&segment.r#use, Some(Use::Held(_))))
            .map(|(position, _)| position)
            .collect();
        self.use_places(held.into_iter().map(|position| (position, sealed(layer))));
    }

    /// Seals for `layer` the first place listed at `at` of `on`, or a new
    /// place listed last when none is.
    pub(crate) fn seal_at(&mut self, on: &str, at: u64, layer: &proto::StoredLayerName) {
        if by_runs(self) {
            return self.seal_at_by_runs(on, at, layer);
        }
        match self.segments().position(on, at) {
            Some(position) => self.use_place(position, sealed(layer)),
            None => {
                self.list_place(proto::Segment {
                    on: String::from(on),
                    at,
                    r#use: sealed(layer),
                });
            }
        }
    }

    /// Of the places held for `layer`: those `named` are sealed for it, and
    /// `by`'s others are free again.
    pub(crate) fn seal_named(
        &mut self,
        layer: &proto::StoredLayerName,
        named: &BTreeSet<(String, u64)>,
        by: &str,
    ) {
        if by_runs(self) {
            return self.seal_named_by_runs(layer, named, by);
        }
        let changed: Vec<(u64, Option<Use>)> = self
            .segments()
            .on_layer(layer)
            .filter_map(|(position, segment)| {
                let Some(Use::Held(held)) = &segment.r#use else {
                    return None;
                };
                if held.layer.as_ref() != Some(layer) {
                    return None;
                }
                if named.contains(&(segment.on.clone(), segment.at)) {
                    Some((position, sealed(layer)))
                } else if held.by == by {
                    Some((position, free()))
                } else {
                    None
                }
            })
            .collect();
        self.use_places(changed);
    }

    /// Frees the places sealed for `layer`, and with `held_too` those held
    /// for it as well.
    pub(crate) fn free_layer(&mut self, layer: &proto::StoredLayerName, held_too: bool) {
        if by_runs(self) {
            return self.free_layer_by_runs(layer, held_too);
        }
        let freed: Vec<u64> = self
            .segments()
            .on_layer(layer)
            .filter(|(_, segment)| match &segment.r#use {
                Some(Use::Sealed(sealed)) => sealed.layer.as_ref() == Some(layer),
                Some(Use::Held(held)) => held_too && held.layer.as_ref() == Some(layer),
                Some(Use::Free(_)) | None => false,
            })
            .map(|(position, _)| position)
            .collect();
        self.use_places(freed.into_iter().map(|position| (position, free())));
    }

    /// Frees each place at `places` that `by` holds for `layer`.
    pub(crate) fn give_back(
        &mut self,
        by: &str,
        layer: Option<&proto::StoredLayerName>,
        places: &[proto::SegmentAt],
    ) {
        if by_runs(self) {
            return self.give_back_by_runs(by, layer, places);
        }
        let named: HashSet<(&str, u64)> = places
            .iter()
            .map(|named| (named.on.as_str(), named.at))
            .collect();
        let freed: Vec<u64> = self
            .segments()
            .held_by_any(by, layer)
            .filter(|(_, segment)| {
                named.contains(&(segment.on.as_str(), segment.at))
                    && matches!(
                        &segment.r#use,
                        Some(Use::Held(held)) if held.by == by && held.layer.as_ref() == layer
                    )
            })
            .map(|(position, _)| position)
            .collect();
        self.use_places(freed.into_iter().map(|position| (position, free())));
    }

    /// Hands the places `from` holds for any of `layers` to `to`.
    pub(crate) fn hand_over(
        &mut self,
        from: &str,
        to: &str,
        layers: &HashSet<proto::StoredLayerName>,
    ) {
        if by_runs(self) {
            return self.hand_over_by_runs(from, to, layers);
        }
        let places = self.segments();
        let handed: Vec<(u64, Use)> = layers
            .iter()
            .flat_map(|layer| places.held_by_any(from, Some(layer)))
            .filter_map(|(position, segment)| match &segment.r#use {
                Some(Use::Held(held))
                    if held.by == from
                        && held
                            .layer
                            .as_ref()
                            .is_some_and(|layer| layers.contains(layer)) =>
                {
                    Some((
                        position,
                        Use::Held(Held {
                            by: String::from(to),
                            ..held.clone()
                        }),
                    ))
                }
                _ => None,
            })
            .collect();
        self.use_places(
            handed
                .into_iter()
                .map(|(position, r#use)| (position, Some(r#use))),
        );
    }
}

pub(super) fn sealed(layer: &proto::StoredLayerName) -> Option<Use> {
    Some(Use::Sealed(proto::segment::Sealed {
        layer: Some(layer.clone()),
    }))
}

pub(super) fn free() -> Option<Use> {
    Some(Use::Free(proto::segment::Free {}))
}
