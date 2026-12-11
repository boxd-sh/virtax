//! The one way to the pool's places: every read and write of the state's
//! segments outside this module goes through the calls here.
//!
//! The order of the places is part of the agreed state, and so of every
//! state encoded: a place is listed where it was first named (a grant or a
//! whole that names a place not listed yet lists it last), it never moves
//! and is never taken out, and only its use (held, sealed or free) changes.
//! Every list these calls give is in that order, its position order; none
//! comes from the order of a map.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::{layer_of, proto};
use crate::state::{Places, State};
use proto::segment::{Held, Use};

/// The pool's places as a state lists them.
#[derive(Clone, Copy)]
pub struct Segments<'a> {
    places: &'a Places,
}

/// How many places of a pool volume are held and sealed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub held: u64,
    pub sealed: u64,
}

impl<'a> Segments<'a> {
    pub(crate) fn of(places: &'a Places) -> Self {
        Self { places }
    }

    /// How many places are listed.
    pub fn len(self) -> u64 {
        self.places.listed()
    }

    pub fn is_empty(self) -> bool {
        self.places.listed() == 0
    }

    /// Every place listed, in position order: a walk of every place.
    pub fn iter(self) -> impl Iterator<Item = &'a proto::Segment> + use<'a> {
        self.places.rows()
    }

    /// Every place listed with its position, in position order: a walk of
    /// every place.
    pub fn positioned(self) -> impl Iterator<Item = (u64, &'a proto::Segment)> + use<'a> {
        self.places.positioned()
    }

    /// The place at `position`.
    pub fn get(self, position: u64) -> Option<&'a proto::Segment> {
        self.places.get(position)
    }

    /// The first place listed at `at` of pool volume `on`, with its
    /// position.
    pub fn at(self, on: &str, at: u64) -> Option<(u64, &'a proto::Segment)> {
        self.places.first(on, at)
    }

    /// The places held or sealed for `layer`, in position order.
    pub fn of_layer(
        self,
        layer: &proto::StoredLayerName,
    ) -> impl Iterator<Item = &'a proto::Segment> + use<'a> {
        let layer = layer.clone();
        self.places
            .rows()
            .filter(move |segment| layer_of(segment) == Some(&layer))
    }

    /// Whether any place is held or sealed for `layer`.
    pub fn has_layer(self, layer: &proto::StoredLayerName) -> bool {
        self.places
            .rows()
            .any(|segment| layer_of(segment) == Some(layer))
    }

    /// How many places are held or sealed for `layer`.
    pub fn count_of(self, layer: &proto::StoredLayerName) -> usize {
        self.places
            .rows()
            .filter(|segment| layer_of(segment) == Some(layer))
            .count()
    }

    /// For each of `layers`, how many places are held or sealed for it: a
    /// table to look in, never to list.
    pub fn count_each(
        self,
        layers: &HashSet<proto::StoredLayerName>,
    ) -> std::collections::HashMap<&'a proto::StoredLayerName, u32> {
        let mut counts = std::collections::HashMap::new();
        for layer in self.places.rows().filter_map(layer_of) {
            if layers.contains(layer) {
                *counts.entry(layer).or_default() += 1;
            }
        }
        counts
    }

    /// The places held for `layer`, by any worker, in position order.
    pub fn held_for(
        self,
        layer: &proto::StoredLayerName,
    ) -> impl Iterator<Item = (&'a proto::Segment, &'a Held)> + use<'a> {
        let layer = layer.clone();
        self.places
            .rows()
            .filter_map(move |segment| match &segment.r#use {
                Some(Use::Held(held)) if held.layer.as_ref() == Some(&layer) => {
                    Some((segment, held))
                }
                _ => None,
            })
    }

    /// Whether any worker holds a place for `layer`.
    pub fn is_held(self, layer: &proto::StoredLayerName) -> bool {
        self.held_for(layer).next().is_some()
    }

    /// The places `by` holds for `layer`, in position order.
    pub fn held_by(
        self,
        by: &str,
        layer: &proto::StoredLayerName,
    ) -> impl Iterator<Item = &'a proto::Segment> + use<'a> {
        let by = String::from(by);
        self.held_for(layer)
            .filter(move |(_, held)| held.by == by)
            .map(|(segment, _)| segment)
    }

    /// Whether `by` holds the place at `at` of `on` for `layer`.
    pub fn holds(
        self,
        on: &str,
        at: u64,
        by: &str,
        layer: Option<&proto::StoredLayerName>,
    ) -> bool {
        self.places.rows().any(|segment| {
            segment.on == on
                && segment.at == at
                && matches!(&segment.r#use, Some(Use::Held(held))
                    if held.by == by && held.layer.as_ref() == layer)
        })
    }

    /// How many of the places of pool volume `on` from `from` up to `to` are
    /// held or sealed, each place listed counted.
    pub fn used_in(self, on: &str, from: u64, to: u64) -> usize {
        self.places
            .rows()
            .filter(|segment| {
                segment.on == on
                    && (from..to).contains(&segment.at)
                    && matches!(segment.r#use, Some(Use::Held(_) | Use::Sealed(_)))
            })
            .count()
    }

    /// Every place held or sealed, as (pool volume, at), in position order.
    pub fn taken(self) -> impl Iterator<Item = (&'a str, u64)> + 'a {
        self.places
            .rows()
            .filter(|segment| matches!(segment.r#use, Some(Use::Held(_) | Use::Sealed(_))))
            .map(|segment| (segment.on.as_str(), segment.at))
    }

    /// The pool volumes some place is listed on, by name.
    pub fn volumes(self) -> BTreeSet<&'a str> {
        self.places
            .rows()
            .map(|segment| segment.on.as_str())
            .collect()
    }

    /// For each pool volume a place is listed on, by name, how many of its
    /// places are held and sealed.
    pub fn counts(self) -> BTreeMap<&'a str, Counts> {
        let mut counts: BTreeMap<&'a str, Counts> = BTreeMap::new();
        for segment in self.places.rows() {
            let counted = counts.entry(segment.on.as_str()).or_default();
            match segment.r#use {
                Some(Use::Held(_)) => counted.held += 1,
                Some(Use::Sealed(_)) => counted.sealed += 1,
                Some(Use::Free(_)) | None => {}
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
        match self.segments().at(on, at) {
            Some((position, _)) => self.use_place(position, Some(held.clone())),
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
        let held: Vec<u64> = self
            .segments()
            .positioned()
            .filter(|(_, segment)| {
                matches!(&segment.r#use, Some(Use::Held(held)) if held.layer.as_ref() == Some(layer))
            })
            .map(|(position, _)| position)
            .collect();
        for position in held {
            self.use_place(position, sealed(layer));
        }
    }

    /// Seals for `layer` the first place listed at `at` of `on`, or a new
    /// place listed last when none is.
    pub(crate) fn seal_at(&mut self, on: &str, at: u64, layer: &proto::StoredLayerName) {
        match self.segments().at(on, at) {
            Some((position, _)) => self.use_place(position, sealed(layer)),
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
        let changed: Vec<(u64, Option<Use>)> = self
            .segments()
            .positioned()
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
        for (position, r#use) in changed {
            self.use_place(position, r#use);
        }
    }

    /// Frees the places sealed for `layer`, and with `held_too` those held
    /// for it as well.
    pub(crate) fn free_layer(&mut self, layer: &proto::StoredLayerName, held_too: bool) {
        let freed: Vec<u64> = self
            .segments()
            .positioned()
            .filter(|(_, segment)| match &segment.r#use {
                Some(Use::Sealed(sealed)) => sealed.layer.as_ref() == Some(layer),
                Some(Use::Held(held)) => held_too && held.layer.as_ref() == Some(layer),
                Some(Use::Free(_)) | None => false,
            })
            .map(|(position, _)| position)
            .collect();
        for position in freed {
            self.use_place(position, free());
        }
    }

    /// Frees each place at `places` that `by` holds for `layer`.
    pub(crate) fn give_back(
        &mut self,
        by: &str,
        layer: Option<&proto::StoredLayerName>,
        places: &[proto::SegmentAt],
    ) {
        let named: HashSet<(&str, u64)> = places
            .iter()
            .map(|named| (named.on.as_str(), named.at))
            .collect();
        let freed: Vec<u64> = self
            .segments()
            .positioned()
            .filter(|(_, segment)| {
                named.contains(&(segment.on.as_str(), segment.at))
                    && matches!(
                        &segment.r#use,
                        Some(Use::Held(held)) if held.by == by && held.layer.as_ref() == layer
                    )
            })
            .map(|(position, _)| position)
            .collect();
        for position in freed {
            self.use_place(position, free());
        }
    }

    /// Hands the places `from` holds for any of `layers` to `to`.
    pub(crate) fn hand_over(
        &mut self,
        from: &str,
        to: &str,
        layers: &HashSet<proto::StoredLayerName>,
    ) {
        let handed: Vec<(u64, Use)> = self
            .segments()
            .positioned()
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
        for (position, r#use) in handed {
            self.use_place(position, Some(r#use));
        }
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
