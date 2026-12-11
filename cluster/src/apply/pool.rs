use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

use super::proto;
use crate::state::places::LayerKey as PlaceKey;
use crate::state::{
    ByHidden, Carried, Images, LayerKey, Layers, Machines, PlaceRuns, Points, PointsOn,
    RunByHolder, RunByLayer, State, Table, Taken, Volumes,
};
use proto::place_run::Use as RunUse;
use proto::segment::Use;
use proto::stored_layer_name::Name;

#[cfg(test)]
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

pub fn point_known(state: &State, point: &str) -> bool {
    let point = String::from(point);
    state.table::<Points>().get(&point).is_some()
        || state.table::<Taken>().get(&point).is_some()
        || state.table::<Carried>().count::<ByHidden>(&point) > 0
}

/// Every hidden point something carries, for the parts of the collection
/// that hold the rest of the state alone.
fn hidden_points(state: &State) -> Vec<String> {
    state
        .table::<Carried>()
        .in_order()
        .map(|carried| carried.hidden.clone())
        .collect()
}

fn referenced(state: &State, layer: &proto::StoredLayerName) -> bool {
    match layer.name.as_ref() {
        Some(Name::Disk(name)) => {
            super::volumes_with(state, name).next().is_some() || state.table::<Images>().names(name)
        }
        Some(Name::Memory(name)) => {
            state.table::<Taken>().in_order().any(|taken| {
                taken.taken.as_ref().is_some_and(|made| {
                    made.memory
                        .iter()
                        .any(|region| region.layers.contains(name))
                })
            }) || state
                .table::<crate::state::Regions>()
                .in_order()
                .any(|row| row.region.layers.contains(name))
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
        let key = LayerKey::named(layer);
        match state
            .table::<Layers>()
            .get(&key)
            .map(|known| known.here.is_empty())
        {
            Some(true) => {
                state.delete::<Layers>(&key);
            }
            Some(false) => {
                state.update::<Layers, _>(&key, |known| known.whole = false);
            }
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
    images: &'a Table<Images>,
    memory: HashSet<&'a str, Quickly>,
    states: HashSet<&'a str, Quickly>,
}

/// The parts of the state that say which layers are referenced.
struct Referrers<'a> {
    volumes: &'a Table<Volumes>,
    images: &'a Table<Images>,
    taken: &'a Table<Taken>,
    regions: &'a Table<crate::state::Regions>,
    points: &'a Table<Points>,
    hidden: &'a [String],
}

impl<'a> Referrers<'a> {
    fn of(state: &'a State, hidden: &'a [String]) -> Self {
        Self {
            volumes: state.table::<Volumes>(),
            images: state.table::<Images>(),
            taken: state.table::<Taken>(),
            regions: state.table::<crate::state::Regions>(),
            points: state.table::<Points>(),
            hidden,
        }
    }
}

impl<'a> Referenced<'a> {
    fn of(by: Referrers<'a>) -> Self {
        let disks = by
            .volumes
            .in_order()
            .flat_map(|volume| volume.chain.iter().map(|layer| layer.layer.as_str()))
            .collect();
        let memory = by
            .taken
            .in_order()
            .filter_map(|taken| taken.taken.as_ref())
            .flat_map(|made| made.memory.iter())
            .flat_map(|region| region.layers.iter().map(String::as_str))
            .chain(
                by.regions
                    .in_order()
                    .flat_map(|row| row.region.layers.iter().map(String::as_str)),
            )
            .collect();
        let states = by
            .points
            .in_order()
            .map(|point| point.id.as_str())
            .chain(by.taken.in_order().map(|taken| taken.point.as_str()))
            .chain(by.hidden.iter().map(String::as_str))
            .collect();
        Self {
            disks,
            images: by.images,
            memory,
            states,
        }
    }

    /// [`Referenced::holds`] for a layer as the places' index names it.
    fn holds_key(&self, layer: &PlaceKey) -> bool {
        match layer {
            PlaceKey::Disk(name) => self.disks.contains(name.as_str()) || self.images.names(name),
            PlaceKey::Memory(name) => self.memory.contains(name.as_str()),
            PlaceKey::State(point) => self.states.contains(point.as_str()),
            PlaceKey::Unnamed => true,
        }
    }

    fn holds(&self, layer: &proto::StoredLayerName) -> bool {
        match layer.name.as_ref() {
            Some(Name::Disk(name)) => self.disks.contains(name.as_str()) || self.images.names(name),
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
    if !runs::by_runs(state) {
        state.give_back(&report.node, report.layer.as_ref(), &report.segments);
        return Ok(super::Answer::of(&proto::Noted {}));
    }
    let mut named = report.segments.clone();
    for span in &report.runs {
        named.extend(
            runs::places_of_span(span)
                .map_err(super::malformed)?
                .map(|(on, at)| proto::SegmentAt { on, at }),
        );
    }
    state.give_back(&report.node, report.layer.as_ref(), &named);
    Ok(super::Answer::of(&proto::Noted {}))
}

#[cfg(test)]
mod collect_once_tests;
#[cfg(test)]
mod collect_oracle_tests;
#[cfg(test)]
mod given_back_tests;
#[cfg(test)]
mod indexed_tests;
#[cfg(test)]
mod local_tests;
#[cfg(test)]
mod rules_tests;
pub(crate) mod runs;
mod segments;

pub use runs::{
    given_back_by_runs, given_back_places, granted_by_runs, granted_places, places_as_runs,
};
pub use segments::{Counts, Segments};

/// What a worker's storage keeps after it started: a memory or state layer
/// the worker holds places for, that nothing refers to and that its storage
/// no longer keeps, will never be finished, and its places are free again.
/// Only the places granted by the worker's reports the cluster had agreed
/// when its storage told it are judged: a later grant may be of a layer the
/// storage began after it told.
pub fn local(state: &mut State, by: &str, local: &proto::reported::Local) -> super::Applied {
    if by.is_empty() {
        return Err(super::malformed(
            "the worker whose storage tells what it keeps",
        ));
    }
    let carried = hidden_points(state);
    if runs::by_runs(state) {
        let referenced = Referenced::of(Referrers::of(state, &carried));
        let kept: HashSet<&proto::StoredLayerName> = local.layers.iter().collect();
        let freed: Vec<proto::PlaceRun> = state
            .table::<PlaceRuns>()
            .from::<RunByHolder>((String::from(by), None))
            .take_while(|run| matches!(&run.r#use, Some(RunUse::Held(held)) if held.by == by))
            .filter(|run| {
                matches!(
                    &run.r#use,
                    Some(RunUse::Held(held))
                        if (held.incarnation, held.sequence) <= (local.incarnation, local.sequence)
                            && held.layer.as_ref().is_some_and(|layer| {
                                matches!(layer.name, Some(Name::Memory(_) | Name::State(_)))
                                    && !referenced.holds(layer)
                                    && !kept.contains(layer)
                            })
                )
            })
            .cloned()
            .collect();
        state.free_where(freed, |_| true);
        return Ok(super::Answer::of(&proto::Noted {}));
    }
    let freed: Vec<u64> = {
        let referenced = Referenced::of(Referrers::of(state, &carried));
        let kept: HashSet<&proto::StoredLayerName> = local.layers.iter().collect();
        state
            .segments()
            .held_by_holder(by)
            .filter(|(_, segment)| {
                if let Some(Use::Held(held)) = &segment.r#use
                    && held.by == by
                    && (held.incarnation, held.sequence) <= (local.incarnation, local.sequence)
                    && let Some(layer) = held.layer.as_ref()
                    && matches!(layer.name, Some(Name::Memory(_) | Name::State(_)))
                    && !referenced.holds(layer)
                    && !kept.contains(layer)
                {
                    return true;
                }
                false
            })
            .map(|(position, _)| position)
            .collect()
    };
    state.use_places(
        freed
            .into_iter()
            .map(|position| (position, segments::free())),
    );
    Ok(super::Answer::of(&proto::Noted {}))
}

/// Forgets what nothing keeps any longer. A part of the state that has
/// nothing in it is not looked through for what could keep it, and each
/// layer is asked once whether something refers to it.
pub fn collect(state: &mut State) -> Collected {
    let sizes = (
        state.table::<Taken>().len(),
        state.table::<PointsOn>().len(),
        state.image_names,
        state.table::<Images>().len(),
        state.table::<Layers>().len(),
    );
    let carried = hidden_points(state);
    forget_taken(state, &carried);
    if !state.table::<PointsOn>().is_empty() {
        let unready: HashSet<&str, Quickly> = state
            .table::<Points>()
            .in_order()
            .filter(|point| !point.ready)
            .map(|point| point.id.as_str())
            .collect();
        let gone: Vec<String> = state
            .table::<PointsOn>()
            .in_order()
            .filter(|on| !unready.contains(on.point.as_str()))
            .map(|on| on.point.clone())
            .collect();
        for point in gone {
            state.delete::<PointsOn>(&point);
        }
    }
    super::images::settle(state);
    super::images::forget_unmade(state);
    collect_agreed(state, sizes, &carried)
}

/// The collection of what nothing keeps, once the points and images are
/// settled: `sizes` is what the state's sizes were before.
/// `carried` is every hidden point something carries, which the collection
/// does not change.
fn collect_agreed(
    state: &mut State,
    sizes: (usize, usize, u64, usize, usize),
    carried: &[String],
) -> Collected {
    let (freed, held) = {
        let referenced = Referenced::of(Referrers::of(state, carried));
        let members = state.table::<crate::state::Members>();
        let places = state.segments();
        let freed_runs: Vec<proto::PlaceRun> = state
            .table::<PlaceRuns>()
            .by::<RunByLayer>(..)
            .filter(|run| {
                crate::state::runs::layer_of(run)
                    .is_some_and(|layer| !referenced.holds_key(&PlaceKey::of(layer)))
            })
            .filter(|run| match &run.r#use {
                Some(RunUse::Sealed(_)) => true,
                Some(RunUse::Held(held)) => held
                    .layer
                    .as_ref()
                    .is_some_and(|layer| members.get(&held.by).is_none() || named_first(layer)),
                None => false,
            })
            .cloned()
            .collect();
        let freed: Vec<u64> = places
            .layers()
            .filter(|layer| !referenced.holds_key(layer))
            .flat_map(|layer| places.on_key(layer))
            .filter(|(_, segment)| match &segment.r#use {
                Some(Use::Sealed(_)) => true,
                Some(Use::Held(held)) => held
                    .layer
                    .as_ref()
                    .is_some_and(|layer| members.get(&held.by).is_none() || named_first(layer)),
                Some(Use::Free(_)) | None => false,
            })
            .map(|(position, _)| position)
            .collect();
        let held: Vec<bool> = state
            .table::<Layers>()
            .in_order()
            .map(|known| {
                known
                    .layer
                    .as_ref()
                    .is_some_and(|layer| referenced.holds(layer))
            })
            .collect();
        ((freed, freed_runs), held)
    };
    let (freed, freed_runs) = freed;
    let mut changed = !freed.is_empty() || !freed_runs.is_empty();
    state.free_where(freed_runs, |_| true);
    state.use_places(
        freed
            .into_iter()
            .map(|position| (position, segments::free())),
    );
    let used = used(state, &held);
    let mut written = Vec::new();
    for (at, known) in state.table::<Layers>().in_order().enumerate() {
        let kept = held.get(at).copied().unwrap_or(false) || used.get(at).copied().unwrap_or(false);
        if known.layer.is_none() {
            written.push(LayerWrite::Delete(LayerKey::of(None)));
            continue;
        }
        if kept {
            continue;
        }
        changed |= known.whole;
        match (known.here.is_empty(), known.whole) {
            (true, _) => written.push(LayerWrite::Delete(LayerKey::of(known.layer.as_ref()))),
            (false, true) => written.push(LayerWrite::NotWhole(LayerKey::of(known.layer.as_ref()))),
            (false, false) => {}
        }
    }
    for write in written {
        match write {
            LayerWrite::Delete(key) => {
                state.delete::<Layers>(&key);
            }
            LayerWrite::NotWhole(key) => {
                state.update::<Layers, _>(&key, |known| known.whole = false);
            }
        }
    }
    let now = (
        state.table::<Taken>().len(),
        state.table::<PointsOn>().len(),
        state.image_names,
        state.table::<Images>().len(),
        state.table::<Layers>().len(),
    );
    match changed || now != sizes {
        true => Collected::Something,
        false => Collected::Nothing,
    }
}

/// What the collection writes to a stored layer nothing keeps.
enum LayerWrite {
    Delete(LayerKey),
    NotWhole(LayerKey),
}

/// Whether a collection changed the state it was given. Collecting is a
/// function of that state alone, so the same state collected again comes
/// to the same: when it changed nothing once, it changes nothing again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Collected {
    Nothing,
    Something,
}

/// Forgets the points taken that no point, machine or carry keeps:
/// `carried` is every hidden point something carries.
fn forget_taken(state: &mut State, carried: &[String]) {
    if state.table::<Taken>().is_empty() {
        return;
    }
    let made = state.table::<Machines>().clone();
    let points: HashSet<&str, Quickly> = state
        .table::<Points>()
        .in_order()
        .map(|point| point.id.as_str())
        .chain(carried.iter().map(String::as_str))
        .collect();
    let machines: HashSet<&str, Quickly> =
        made.in_order().map(|machine| machine.id.as_str()).collect();
    let carried_on: HashSet<&str, Quickly> = made
        .in_order()
        .filter_map(|machine| machine.from.as_deref())
        .collect();
    let moving = made.in_order().any(|machine| machine.moving.is_some());
    let gone: Vec<String> = state
        .table::<Taken>()
        .in_order()
        .filter(|taken| {
            !(points.contains(taken.point.as_str())
                || (moving && taken.machine.is_empty())
                || (!taken.machine.is_empty() && machines.contains(taken.machine.as_str()))
                || carried_on.contains(taken.point.as_str()))
        })
        .map(|taken| taken.point.clone())
        .collect();
    for point in gone {
        state.delete::<Taken>(&point);
    }
}

/// For each of the state's layers, whether it is named, not `held` by a
/// reference, and still has a segment held or sealed for it; the segments
/// are looked through only when some named layer is not referenced.
fn used(state: &State, held: &[bool]) -> Vec<bool> {
    let layers = state.table::<Layers>();
    let mut asked: HashMap<&proto::StoredLayerName, bool, Quickly> = layers
        .in_order()
        .zip(held)
        .filter(|(_, held)| !**held)
        .filter_map(|(known, _)| known.layer.as_ref())
        .map(|layer| (layer, false))
        .collect();
    if asked.is_empty() {
        return vec![false; layers.len()];
    }
    let places = state.segments();
    for (layer, found) in &mut asked {
        *found = places.has_layer(layer);
    }
    layers
        .in_order()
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
