#![allow(
    deprecated,
    reason = "the pool module is the one place that reads and writes the state's segments"
)]
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

use super::proto;
use crate::state::State;
use proto::segment::Use;
use proto::stored_layer_name::Name;

pub fn layer_of(segment: &proto::Segment) -> Option<&proto::StoredLayerName> {
    match segment.r#use.as_ref()? {
        Use::Held(held) => held.layer.as_ref(),
        Use::Sealed(sealed) => sealed.layer.as_ref(),
        Use::Free(_) => None,
    }
}

pub fn has_segments(state: &State, layer: &proto::StoredLayerName) -> bool {
    state.segments().has_layer(layer)
}

pub fn point_known(state: &proto::State, point: &str) -> bool {
    state.points.iter().any(|known| known.id == point)
        || state.taken.iter().any(|taken| taken.point == point)
        || state.carried.values().any(|hidden| hidden == point)
}

fn referenced(state: &State, layer: &proto::StoredLayerName) -> bool {
    match layer.name.as_ref() {
        Some(Name::Disk(name)) => {
            state
                .volumes
                .iter()
                .any(|volume| volume.chain.iter().any(|known| known.layer == *name))
                || state.images.iter().any(|image| image.layer == *name)
        }
        Some(Name::Memory(name)) => {
            state.taken.iter().any(|taken| {
                taken.taken.as_ref().is_some_and(|made| {
                    made.memory
                        .iter()
                        .any(|region| region.layers.contains(name))
                })
            }) || state
                .regions
                .iter()
                .any(|region| region.layers.contains(name))
        }
        Some(Name::State(point)) => point_known(state, point),
        None => true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Release {
    Sealed,
    HeldToo,
}

pub fn release(state: &mut State, layers: &[proto::StoredLayerName], release: Release) {
    for layer in layers {
        if referenced(state, layer) {
            continue;
        }
        free(state, layer, release);
        let at = state
            .layers
            .iter()
            .position(|known| known.layer.as_ref() == Some(layer));
        match at {
            Some(at) if state.layers[at].here.is_empty() => {
                state.layers.remove(at);
            }
            Some(at) => state.layers[at].whole = false,
            None => {}
        }
    }
}

pub fn free(state: &mut State, layer: &proto::StoredLayerName, release: Release) {
    state.free_layer(layer, release == Release::HeldToo);
}

/// A hash for the sets the collection only asks "is it in?", which is many
/// times faster than the default one over the names of every segment's layer.
#[derive(Default, Clone, Copy)]
pub(super) struct Quick(u64);

impl Hasher for Quick {
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.0 = (self.0.rotate_left(5) ^ u64::from_le_bytes(word))
                .wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

pub(super) type Quickly = BuildHasherDefault<Quick>;

struct Referenced<'a> {
    disks: HashSet<&'a str, Quickly>,
    memory: HashSet<&'a str, Quickly>,
    states: HashSet<&'a str, Quickly>,
}

/// The parts of the state that say which layers are referenced.
struct Referrers<'a> {
    volumes: &'a [proto::Volume],
    images: &'a [proto::ImageLayer],
    taken: &'a [proto::PointTaken],
    regions: &'a [proto::MachineRegion],
    points: &'a [super::model::Point],
    carried: &'a HashMap<String, String>,
}

impl<'a> Referenced<'a> {
    fn of(by: Referrers<'a>) -> Self {
        let disks = by
            .volumes
            .iter()
            .flat_map(|volume| volume.chain.iter().map(|layer| layer.layer.as_str()))
            .chain(by.images.iter().map(|image| image.layer.as_str()))
            .collect();
        let memory = by
            .taken
            .iter()
            .filter_map(|taken| taken.taken.as_ref())
            .flat_map(|made| made.memory.iter())
            .flat_map(|region| region.layers.iter().map(String::as_str))
            .chain(
                by.regions
                    .iter()
                    .flat_map(|region| region.layers.iter().map(String::as_str)),
            )
            .collect();
        let states = by
            .points
            .iter()
            .map(|point| point.id.as_str())
            .chain(by.taken.iter().map(|taken| taken.point.as_str()))
            .chain(by.carried.values().map(String::as_str))
            .collect();
        Self {
            disks,
            memory,
            states,
        }
    }

    /// Every layer referred to, by its fixed hash.
    fn hashes(&self) -> HashSet<u64> {
        let mut hashes =
            HashSet::with_capacity(self.disks.len() + self.memory.len() + self.states.len());
        hashes.extend(
            self.disks
                .iter()
                .map(|name| places::layer_hash(places::DISK, name)),
        );
        hashes.extend(
            self.memory
                .iter()
                .map(|name| places::layer_hash(places::MEMORY, name)),
        );
        hashes.extend(
            self.states
                .iter()
                .map(|name| places::layer_hash(places::STATE, name)),
        );
        hashes
    }

    fn holds(&self, layer: &proto::StoredLayerName) -> bool {
        match layer.name.as_ref() {
            Some(Name::Disk(name)) => self.disks.contains(name.as_str()),
            Some(Name::Memory(name)) => self.memory.contains(name.as_str()),
            Some(Name::State(point)) => self.states.contains(point.as_str()),
            None => true,
        }
    }
}

fn named_first(layer: &proto::StoredLayerName) -> bool {
    matches!(layer.name, Some(Name::Disk(_)))
}

pub fn given_back(state: &mut State, report: &proto::reported::GivenBack) -> super::Applied {
    state.give_back(&report.node, report.layer.as_ref(), &report.segments);
    Ok(super::Answer::of(&proto::Noted {}))
}

#[cfg(test)]
mod again_tests;
#[cfg(test)]
mod candidates_tests;
#[cfg(test)]
mod collect_once_tests;
#[cfg(test)]
mod collect_oracle_tests;
#[cfg(test)]
mod given_back_tests;
#[cfg(test)]
mod local_tests;
mod places;
#[cfg(test)]
mod places_tests;
mod segments;

pub use places::Places;
pub use segments::{Counts, Segments};

/// What a worker's storage keeps after it started: a memory or state layer
/// the worker holds places for, that nothing refers to and that its storage
/// no longer keeps, will never be finished, and its places are free again.
/// Only the places granted by the worker's reports the cluster had agreed
/// when its storage told it are judged: a later grant may be of a layer the
/// storage began after it told.
pub fn local(state: &mut State, by: &str, local: &proto::reported::Local) -> super::Applied {
    let (state, places) = state.parts_mut();
    local_agreed(state, places, by, local)
}

fn local_agreed(
    state: &mut proto::State,
    places: &mut Places,
    by: &str,
    local: &proto::reported::Local,
) -> super::Applied {
    if by.is_empty() {
        return Err(super::malformed(
            "the worker whose storage tells what it keeps",
        ));
    }
    let referenced = Referenced::of(Referrers {
        volumes: &state.volumes,
        images: &state.images,
        taken: &state.taken,
        regions: &state.regions,
        points: &state.points,
        carried: &state.carried,
    });
    let kept: HashSet<&proto::StoredLayerName> = local.layers.iter().collect();
    let mut freed = Vec::new();
    for (layer, positions) in places.layers() {
        if !matches!(layer.name, Some(Name::Memory(_) | Name::State(_)))
            || referenced.holds(layer)
            || kept.contains(layer)
        {
            continue;
        }
        for position in positions.iter() {
            let position = *position as usize;
            if let Some(Use::Held(held)) = places.get(position).and_then(|s| s.r#use.as_ref())
                && held.layer.as_ref() == Some(layer)
                && held.by == by
                && (held.incarnation, held.sequence) <= (local.incarnation, local.sequence)
            {
                freed.push(position);
            }
        }
    }
    freed.sort_unstable();
    for position in freed {
        places.set_use(position, Some(Use::Free(proto::segment::Free {})));
    }
    Ok(super::Answer::of(&proto::Noted {}))
}

/// Forgets what nothing keeps any longer. A part of the state that has
/// nothing in it is not looked through for what could keep it, and each
/// layer is asked once whether something refers to it.
pub fn collect(state: &mut State) -> Collected {
    let sizes = (
        state.taken.len(),
        state.point_on.len(),
        state.image_names,
        state.images.len(),
        state.layers.len(),
    );
    {
        let state = state.parts_mut().0;
        forget_taken(state);
        if !state.point_on.is_empty() {
            let unready: HashSet<&str, Quickly> = state
                .points
                .iter()
                .filter(|point| !point.ready)
                .map(|point| point.id.as_str())
                .collect();
            state
                .point_on
                .retain(|point, _| unready.contains(point.as_str()));
        }
    }
    super::images::settle(state);
    super::images::forget_unmade(state);
    let (state, places) = state.parts_mut();
    collect_agreed(state, places, sizes)
}

/// The collection of what nothing keeps, once the points and images are
/// settled: `sizes` is what the state's sizes were before.
fn collect_agreed(
    state: &mut proto::State,
    places: &mut Places,
    sizes: (usize, usize, u64, usize, usize),
) -> Collected {
    let mut changed = false;
    let referenced = Referenced::of(Referrers {
        volumes: &state.volumes,
        images: &state.images,
        taken: &state.taken,
        regions: &state.regions,
        points: &state.points,
        carried: &state.carried,
    });
    let members: HashSet<&str, Quickly> = state
        .members
        .iter()
        .filter_map(|member| match member.node.as_ref()?.kind.as_ref()? {
            proto::learner::Kind::Worker(worker) => Some(worker.name.as_str()),
            proto::learner::Kind::Ingress(ingress) => Some(ingress.name.as_str()),
        })
        .collect();
    let hashes = referenced.hashes();
    let named = named(&members);
    let freed = match places.candidates(&hashes, &named) {
        Some(layers) => unkept(places, layers, &referenced, &members),
        None => unkept(places, places.layers(), &referenced, &members),
    };
    changed |= !freed.is_empty();
    for position in freed {
        places.set_use(position, Some(Use::Free(proto::segment::Free {})));
    }
    places.collected(hashes, named);
    let held: Vec<bool> = state
        .layers
        .iter()
        .map(|known| {
            known
                .layer
                .as_ref()
                .is_some_and(|layer| referenced.holds(layer))
        })
        .collect();
    let used = used(state, places, &held);
    let mut at = 0;
    state.layers.retain_mut(|known| {
        let kept = held.get(at).copied().unwrap_or(false) || used.get(at).copied().unwrap_or(false);
        at += 1;
        if known.layer.is_none() {
            return false;
        }
        if kept {
            return true;
        }
        changed |= known.whole;
        known.whole = false;
        !known.here.is_empty()
    });
    let now = (
        state.taken.len(),
        state.point_on.len(),
        state.image_names,
        state.images.len(),
        state.layers.len(),
    );
    match changed || now != sizes {
        true => Collected::Something,
        false => Collected::Nothing,
    }
}

/// The positions of the places nothing keeps any longer, in order: those
/// sealed for a layer nothing refers to, and those held for one by a worker
/// that is no longer a member, or held for a disk's layer. Only the places
/// of layers nothing refers to are looked at, each checked as it is listed.
fn unkept<'p>(
    places: &Places,
    layers: impl IntoIterator<Item = (&'p proto::StoredLayerName, &'p std::sync::Arc<Vec<u32>>)>,
    referenced: &Referenced<'_>,
    members: &HashSet<&str, Quickly>,
) -> Vec<usize> {
    let mut freed = Vec::new();
    for (layer, positions) in layers {
        if referenced.holds(layer) {
            continue;
        }
        for position in positions.iter() {
            let position = *position as usize;
            let Some(segment) = places.get(position) else {
                continue;
            };
            if layer_of(segment) != Some(layer) {
                continue;
            }
            let free = match &segment.r#use {
                Some(Use::Sealed(_)) => true,
                Some(Use::Held(held)) => !members.contains(held.by.as_str()) || named_first(layer),
                Some(Use::Free(_)) | None => false,
            };
            if free {
                freed.push(position);
            }
        }
    }
    freed.sort_unstable();
    freed
}

/// The members' names, in order.
fn named(members: &HashSet<&str, Quickly>) -> Vec<String> {
    let mut named: Vec<String> = members.iter().map(|name| String::from(*name)).collect();
    named.sort_unstable();
    named
}

/// Keeps what the collection that ends a change finds, as it is found when a
/// change is applied again without its collection, which changed nothing the
/// first time: the layers referred to and the members, the layers written
/// before it forgotten.
pub(crate) fn collected_again(state: &mut State) {
    let (state, places) = state.parts_mut();
    let referenced = Referenced::of(Referrers {
        volumes: &state.volumes,
        images: &state.images,
        taken: &state.taken,
        regions: &state.regions,
        points: &state.points,
        carried: &state.carried,
    });
    let members: HashSet<&str, Quickly> = state
        .members
        .iter()
        .filter_map(|member| match member.node.as_ref()?.kind.as_ref()? {
            proto::learner::Kind::Worker(worker) => Some(worker.name.as_str()),
            proto::learner::Kind::Ingress(ingress) => Some(ingress.name.as_str()),
        })
        .collect();
    places.collected(referenced.hashes(), named(&members));
}

/// Whether the collection would free a place if it went through every place
/// rather than through the layers nothing refers to: what is worked out
/// beside the places checked against the places themselves.
pub(crate) fn would_free_any(state: &State) -> bool {
    let referenced = Referenced::of(Referrers {
        volumes: &state.volumes,
        images: &state.images,
        taken: &state.taken,
        regions: &state.regions,
        points: &state.points,
        carried: &state.carried,
    });
    let members: HashSet<&str, Quickly> = state
        .members
        .iter()
        .filter_map(|member| match member.node.as_ref()?.kind.as_ref()? {
            proto::learner::Kind::Worker(worker) => Some(worker.name.as_str()),
            proto::learner::Kind::Ingress(ingress) => Some(ingress.name.as_str()),
        })
        .collect();
    state.segments().iter().any(|segment| match &segment.r#use {
        Some(Use::Sealed(sealed)) => sealed
            .layer
            .as_ref()
            .is_some_and(|layer| !referenced.holds(layer)),
        Some(Use::Held(held)) => held.layer.as_ref().is_some_and(|layer| {
            !referenced.holds(layer) && (!members.contains(held.by.as_str()) || named_first(layer))
        }),
        Some(Use::Free(_)) | None => false,
    })
}

/// Whether a collection changed the state it was given. Collecting is a
/// function of that state alone, so the same state collected again comes
/// to the same: when it changed nothing once, it changes nothing again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Collected {
    Nothing,
    Something,
}

/// Forgets the points taken that no point, machine or carry keeps.
fn forget_taken(state: &mut proto::State) {
    if state.taken.is_empty() {
        return;
    }
    let points: HashSet<&str, Quickly> = state
        .points
        .iter()
        .map(|point| point.id.as_str())
        .chain(state.carried.values().map(String::as_str))
        .collect();
    let machines: HashSet<&str, Quickly> = state
        .machines
        .iter()
        .map(|machine| machine.id.as_str())
        .collect();
    let carried_on: HashSet<&str, Quickly> = state
        .machines
        .iter()
        .filter_map(|machine| machine.from.as_deref())
        .collect();
    let moving = state
        .machines
        .iter()
        .any(|machine| machine.moving.is_some());
    state.taken.retain(|taken| {
        points.contains(taken.point.as_str())
            || (moving && taken.machine.is_empty())
            || (!taken.machine.is_empty() && machines.contains(taken.machine.as_str()))
            || carried_on.contains(taken.point.as_str())
    });
}

/// For each of the state's layers, whether it is named, not `held` by a
/// reference, and still has a segment held or sealed for it; the segments
/// are looked through only when some named layer is not referenced.
fn used(state: &proto::State, places: &Places, held: &[bool]) -> Vec<bool> {
    let mut asked: HashMap<&proto::StoredLayerName, bool, Quickly> = state
        .layers
        .iter()
        .zip(held)
        .filter(|(_, held)| !**held)
        .filter_map(|(known, _)| known.layer.as_ref())
        .map(|layer| (layer, false))
        .collect();
    if asked.is_empty() {
        return vec![false; state.layers.len()];
    }
    for (layer, found) in &mut asked {
        *found = !places.of_layer(layer).is_empty();
    }
    state
        .layers
        .iter()
        .map(|known| {
            known
                .layer
                .as_ref()
                .is_some_and(|layer| asked.get(layer) == Some(&true))
        })
        .collect()
}

pub fn seal(state: &mut State, layer: &proto::StoredLayerName) {
    state.seal_layer(layer);
}
