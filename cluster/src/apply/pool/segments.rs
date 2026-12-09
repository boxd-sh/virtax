//! The one way to the pool's places: every read and write of the state's
//! segments outside this module goes through the calls here.
//!
//! The order of the places is part of the agreed state, and so of every
//! state encoded: a place is listed where it was first named (a grant or a
//! whole that names a place not listed yet appends it), it never moves and
//! is never taken out, and only its use (held, sealed or free) changes.
//! Every list these calls give is in that order, its position order; none
//! comes from the order of a map.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::{Places, layer_of, proto};
use crate::state::State;
use proto::segment::{Held, Use};

/// The pool's places as a state lists them.
#[derive(Clone, Copy)]
pub struct Segments<'a> {
    all: &'a Places,
}

/// How many places of a pool volume are held and sealed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub held: u64,
    pub sealed: u64,
}

impl<'a> Segments<'a> {
    pub(crate) fn of(all: &'a Places) -> Self {
        Self { all }
    }

    /// How many places are listed.
    pub fn len(self) -> usize {
        self.all.len()
    }

    pub fn is_empty(self) -> bool {
        self.all.is_empty()
    }

    /// Every place listed, in position order.
    pub fn iter(self) -> impl Iterator<Item = &'a proto::Segment> + use<'a> {
        self.all.iter()
    }

    /// The place at `position`.
    pub fn get(self, position: usize) -> Option<&'a proto::Segment> {
        self.all.get(position)
    }

    /// The first place listed at `at` of pool volume `on`, with its
    /// position.
    pub fn at(self, on: &str, at: u64) -> Option<(usize, &'a proto::Segment)> {
        let position = self.all.first(on, at)?;
        self.all.get(position).map(|segment| (position, segment))
    }

    /// The places held or sealed for `layer`, in position order.
    pub fn of_layer(
        self,
        layer: &proto::StoredLayerName,
    ) -> impl Iterator<Item = &'a proto::Segment> + use<'a> {
        let all = self.all;
        let positions = all.of_layer(layer);
        (0..positions.len()).filter_map(move |at| all.get(positions[at] as usize))
    }

    /// Whether any place is held or sealed for `layer`.
    pub fn has_layer(self, layer: &proto::StoredLayerName) -> bool {
        !self.all.of_layer(layer).is_empty()
    }

    /// How many places are held or sealed for `layer`.
    pub fn count_of(self, layer: &proto::StoredLayerName) -> usize {
        self.all.of_layer(layer).len()
    }

    /// For each of `layers`, how many places are held or sealed for it: a
    /// table to look in, never to list.
    pub fn count_each(
        self,
        layers: &HashSet<proto::StoredLayerName>,
    ) -> std::collections::HashMap<&'a proto::StoredLayerName, u32> {
        let mut counts = std::collections::HashMap::new();
        for layer in layers {
            let positions = self.all.of_layer(layer);
            if let Some(found) = positions
                .first()
                .and_then(|position| self.all.get(*position as usize))
                .and_then(layer_of)
            {
                counts.insert(found, u32::try_from(positions.len()).unwrap_or(u32::MAX));
            }
        }
        counts
    }

    /// The places held for `layer`, by any worker, in position order.
    pub fn held_for(
        self,
        layer: &proto::StoredLayerName,
    ) -> impl Iterator<Item = (&'a proto::Segment, &'a Held)> + use<'a> {
        self.of_layer(layer)
            .filter_map(|segment| match &segment.r#use {
                Some(Use::Held(held)) => Some((segment, held)),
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
        self.all.every_at(on, at).into_iter().any(|position| {
            self.all.get(position).is_some_and(|segment| {
                matches!(&segment.r#use, Some(Use::Held(held))
                    if held.by == by && held.layer.as_ref() == layer)
            })
        })
    }

    /// How many of the places of pool volume `on` from `from` up to `to` are
    /// held or sealed, each place listed counted.
    pub fn used_in(self, on: &str, from: u64, to: u64) -> usize {
        self.all
            .within(on, from, to)
            .into_iter()
            .filter(|position| {
                self.all.get(*position).is_some_and(|segment| {
                    matches!(segment.r#use, Some(Use::Held(_) | Use::Sealed(_)))
                })
            })
            .count()
    }

    /// Every place held or sealed, as (pool volume, at), in position order.
    pub fn taken(self) -> impl Iterator<Item = (&'a str, u64)> + 'a {
        self.all
            .iter()
            .filter(|segment| matches!(segment.r#use, Some(Use::Held(_) | Use::Sealed(_))))
            .map(|segment| (segment.on.as_str(), segment.at))
    }

    /// The pool volumes some place is listed on, by name.
    pub fn volumes(self) -> BTreeSet<&'a str> {
        self.all.counted().map(|(on, _, _)| on).collect()
    }

    /// For each pool volume a place is listed on, by name, how many of its
    /// places are held and sealed.
    pub fn counts(self) -> BTreeMap<&'a str, Counts> {
        self.all
            .counted()
            .map(|(on, held, sealed)| (on, Counts { held, sealed }))
            .collect()
    }
}

/// Every write of the pool's places, each finding what it writes through
/// what is worked out beside them.
impl State {
    /// Gives the place at `at` of `on` the use `held`: the first place listed
    /// there, or a new place appended when none is.
    pub(crate) fn hold(&mut self, on: &str, at: u64, held: &Use) {
        set_or_push(self.parts_mut().1, on, at, Some(held.clone()));
    }

    /// Seals for `layer` every place held for it.
    pub(crate) fn seal_layer(&mut self, layer: &proto::StoredLayerName) {
        let places = self.parts_mut().1;
        let held: Vec<usize> = of_layer(places, layer, |segment| {
            matches!(segment.r#use, Some(Use::Held(_)))
        });
        for position in held {
            places.set_use(position, sealed(layer));
        }
    }

    /// Seals for `layer` the first place listed at `at` of `on`, or a new
    /// place appended when none is.
    pub(crate) fn seal_at(&mut self, on: &str, at: u64, layer: &proto::StoredLayerName) {
        set_or_push(self.parts_mut().1, on, at, sealed(layer));
    }

    /// Of the places held for `layer`: those `named` are sealed for it, and
    /// `by`'s others are free again.
    pub(crate) fn seal_named(
        &mut self,
        layer: &proto::StoredLayerName,
        named: &BTreeSet<(String, u64)>,
        by: &str,
    ) {
        let places = self.parts_mut().1;
        let mut sealing = Vec::new();
        let mut freeing = Vec::new();
        for position in places.of_layer(layer).iter() {
            let position = *position as usize;
            let Some(segment) = places.get(position) else {
                continue;
            };
            let Some(Use::Held(held)) = &segment.r#use else {
                continue;
            };
            if named.contains(&(segment.on.clone(), segment.at)) {
                sealing.push(position);
            } else if held.by == by {
                freeing.push(position);
            }
        }
        for position in sealing {
            places.set_use(position, sealed(layer));
        }
        for position in freeing {
            places.set_use(position, free());
        }
    }

    /// Frees the places sealed for `layer`, and with `held_too` those held
    /// for it as well.
    pub(crate) fn free_layer(&mut self, layer: &proto::StoredLayerName, held_too: bool) {
        let places = self.parts_mut().1;
        let freed = of_layer(places, layer, |segment| match &segment.r#use {
            Some(Use::Sealed(_)) => true,
            Some(Use::Held(_)) => held_too,
            Some(Use::Free(_)) | None => false,
        });
        for position in freed {
            places.set_use(position, free());
        }
    }

    /// Frees each place at `named` that `by` holds for `layer`.
    pub(crate) fn give_back(
        &mut self,
        by: &str,
        layer: Option<&proto::StoredLayerName>,
        named: &[proto::SegmentAt],
    ) {
        let places = self.parts_mut().1;
        for one in named {
            let theirs: Vec<usize> = places
                .every_at(&one.on, one.at)
                .into_iter()
                .filter(|position| {
                    places.get(*position).is_some_and(|segment| {
                        matches!(
                            &segment.r#use,
                            Some(Use::Held(held)) if held.by == by && held.layer.as_ref() == layer
                        )
                    })
                })
                .collect();
            for position in theirs {
                places.set_use(position, free());
            }
        }
    }

    /// Hands the places `from` holds for any of `layers` to `to`.
    pub(crate) fn hand_over(
        &mut self,
        from: &str,
        to: &str,
        layers: &HashSet<proto::StoredLayerName>,
    ) {
        let places = self.parts_mut().1;
        let mut handed: Vec<(usize, Held)> = Vec::new();
        for layer in layers {
            for position in places.of_layer(layer).iter() {
                let position = *position as usize;
                if let Some(Use::Held(held)) = places.get(position).and_then(|s| s.r#use.as_ref())
                    && held.by == from
                {
                    handed.push((
                        position,
                        Held {
                            by: String::from(to),
                            ..held.clone()
                        },
                    ));
                }
            }
        }
        handed.sort_by_key(|(position, _)| *position);
        for (position, held) in handed {
            places.set_use(position, Some(Use::Held(held)));
        }
    }
}

/// The positions of the places held or sealed for `layer` that `picked`
/// picks, in order.
fn of_layer(
    places: &Places,
    layer: &proto::StoredLayerName,
    picked: impl Fn(&proto::Segment) -> bool,
) -> Vec<usize> {
    places
        .of_layer(layer)
        .iter()
        .map(|position| *position as usize)
        .filter(|position| places.get(*position).is_some_and(&picked))
        .collect()
}

/// Gives the first place listed at `at` of `on` the use `with`, or appends a
/// new place with it when none is.
fn set_or_push(places: &mut Places, on: &str, at: u64, with: Option<Use>) {
    match places.first(on, at) {
        Some(position) => places.set_use(position, with),
        None => places.push(proto::Segment {
            on: String::from(on),
            at,
            r#use: with,
        }),
    }
}

fn sealed(layer: &proto::StoredLayerName) -> Option<Use> {
    Some(Use::Sealed(proto::segment::Sealed {
        layer: Some(layer.clone()),
    }))
}

fn free() -> Option<Use> {
    Some(Use::Free(proto::segment::Free {}))
}
