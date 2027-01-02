#[cfg(test)]
use std::collections::HashMap;
use std::collections::{BTreeSet, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

use super::proto;
use crate::state::places::LayerKey as PlaceKey;
use crate::state::{
    ByHidden, Carried, Derived, Images, LayerKey, LayerRef, Layers, Machines, Points, PointsOn,
    Rows, State, Taken,
};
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

pub(super) fn referenced(state: &State, layer: &proto::StoredLayerName) -> bool {
    layer.name.is_none() || state.derived().referenced(layer)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Release {
    Sealed,
    HeldToo,
}

impl Release {
    /// What a layer let go of without its holder saying so loses: below the
    /// ninth rules its held places too; from them only its sealed ones, as
    /// a place a member holds is free again only once it gives it back.
    pub fn unsaid(state: &State) -> Self {
        match crate::rules::ninth(state) {
            true => Self::Sealed,
            false => Self::HeldToo,
        }
    }
}

pub fn release(state: &mut State, layers: &[proto::StoredLayerName], release: Release) {
    for layer in layers {
        if referenced(state, layer) {
            continue;
        }
        free(state, layer, release);
        if crate::rules::ninth(state) && state.segments().has_layer(layer) {
            continue;
        }
        let key = LayerKey::named(layer);
        match state
            .table::<Layers>()
            .get(&key)
            .map(|known| (known.here.is_empty(), known.whole))
        {
            Some((true, _)) => {
                state.delete::<Layers>(&key);
            }
            Some((false, true)) => {
                state.update::<Layers, _>(&key, |known| known.whole = false);
            }
            Some((false, false)) | None => {}
        }
    }
}

pub fn free(state: &mut State, layer: &proto::StoredLayerName, release: Release) {
    state.free_layer(layer, release == Release::HeldToo);
}

/// Frees what `by` said it is done with of `layer`: its sealed places,
/// and below the ninth rules every place held for it, whoever holds it;
/// from them only those `by` itself holds.
pub fn free_said(state: &mut State, layer: &proto::StoredLayerName, by: &str) {
    match crate::rules::ninth(state) {
        true => state.free_layer_of(layer, by),
        false => free(state, layer, Release::HeldToo),
    }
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

/// Which stored layers some row refers to, as the state's derived count
/// has them: read by key, walking no kind.
struct Referenced<'a> {
    derived: &'a Derived,
}

impl<'a> Referenced<'a> {
    fn of(state: &'a State) -> Self {
        Self {
            derived: state.derived(),
        }
    }

    fn holds(&self, layer: &proto::StoredLayerName) -> bool {
        layer.name.is_none() || self.derived.referenced(layer)
    }
}

fn named_first(layer: &proto::StoredLayerName) -> bool {
    matches!(layer.name, Some(Name::Disk(_)))
}

pub fn given_back(state: &mut State, report: &proto::reported::GivenBack) -> super::Applied {
    let runs = places_of_runs(&report.runs)?;
    let places: Vec<proto::SegmentAt> = report
        .segments
        .iter()
        .cloned()
        .chain(runs.into_iter().map(|(on, at)| proto::SegmentAt { on, at }))
        .collect();
    state.give_back(&report.node, report.layer.as_ref(), &places);
    Ok(super::Answer::of(&proto::Noted {}))
}

/// The most places a change may name by runs.
const MOST_PLACES_BY_RUNS: u64 = 1 << 16;

/// The places `runs` name, each run's one by one, 64 MiB apart: none below
/// the fifth rules, which never read a report's runs, as a build that does
/// not know them does not. A run that names no place, more places than a
/// change may, or a place past the end of a volume is malformed.
pub(super) fn places_of_runs(
    runs: &[proto::PlaceRun],
) -> Result<Vec<(String, u64)>, super::Refusal> {
    let mut places = Vec::new();
    for run in runs {
        let fits = run.length > 0
            && u64::try_from(places.len())
                .ok()
                .and_then(|named| named.checked_add(run.length))
                .is_some_and(|named| named <= MOST_PLACES_BY_RUNS)
            && (run.length - 1)
                .checked_mul(crate::state::runs::PLACE)
                .and_then(|last| run.at.checked_add(last))
                .is_some();
        if run.on.is_empty() || !fits {
            return Err(super::malformed_for_runs(
                "runs of places that each name at least one place, within a volume and the most a change may name",
            ));
        }
        places.extend(
            (0..run.length).map(|n| (run.on.clone(), run.at + n * crate::state::runs::PLACE)),
        );
    }
    Ok(places)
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
mod member_walk_tests;
#[cfg(test)]
mod rules_tests;
mod segments;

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
    let ninth = crate::rules::ninth(state);
    let freed: Vec<u64> = {
        let referenced = Referenced::of(state);
        let kept: HashSet<&proto::StoredLayerName> = local.layers.iter().collect();
        let not_kept: HashSet<&proto::StoredLayerName> = local.not_kept.iter().collect();
        let let_go = |layer: &proto::StoredLayerName| match local.changed {
            true => not_kept.contains(layer),
            false => !kept.contains(layer),
        };
        state
            .segments()
            .held_by_holder(by)
            .filter(|(_, segment)| {
                if let Some(Use::Held(held)) = &segment.r#use
                    && held.by == by
                    && (held.incarnation, held.sequence) <= (local.incarnation, local.sequence)
                    && let Some(layer) = held.layer.as_ref()
                    && (matches!(layer.name, Some(Name::Memory(_) | Name::State(_)))
                        || (ninth && named_first(layer)))
                    && !referenced.holds(layer)
                    && let_go(layer)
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
        state.image_names(),
        state.table::<Images>().len(),
        state.table::<Layers>().len(),
    );
    let carried = hidden_points(state);
    forget_taken(state, &carried);
    forget_point_on(state);
    super::images::settle(state);
    super::images::forget_unmade(state);
    collect_agreed(state, sizes)
}

/// The collection of what nothing keeps, once the points and images are
/// settled: `sizes` is what the state's sizes were before.
fn collect_agreed(state: &mut State, sizes: (usize, usize, u64, usize, usize)) -> Collected {
    let looked = Looked::of(state);
    let freed = freed(state, looked.as_ref());
    #[cfg(debug_assertions)]
    if COLLECTED_BEFORE.get() && looked.is_some() {
        assert_eq!(
            freed,
            self::freed(state, None),
            "the places a change touched are the walk's"
        );
    }
    let mut changed = !freed.is_empty();
    state.use_places(
        freed
            .into_iter()
            .map(|position| (position, segments::free())),
    );
    let (written, whole) = layer_writes(state, looked.as_ref());
    #[cfg(debug_assertions)]
    if COLLECTED_BEFORE.get() && looked.is_some() {
        assert_eq!(
            (&written, whole),
            (&layer_writes(state, None).0, layer_writes(state, None).1),
            "the stored layers a change touched are the walk's"
        );
    }
    changed |= whole;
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
        state.image_names(),
        state.table::<Images>().len(),
        state.table::<Layers>().len(),
    );
    match changed || now != sizes {
        true => Collected::Something,
        false => Collected::Nothing,
    }
}

/// The layers a change may have left to collect, as the places' index and
/// the stored layers key them: those a written row of a kind that refers to
/// layers names or named (its count may have fallen to nothing), those a
/// written place holds or held, and the stored layers written. After a
/// collection nothing else is left to collect, so these are all a change
/// can make collectable. `None` when a kind was taken in whole, or a
/// member's row was deleted (the places a member that left held go whatever
/// their layer), and every layer is looked at. A member written in place
/// frees nothing: a place is freed for its holder only once the holder has
/// no row.
struct Looked {
    places: BTreeSet<PlaceKey>,
    layers: BTreeSet<LayerKey>,
}

impl Looked {
    fn of(state: &State) -> Option<Self> {
        if !state.is_settled() {
            return None;
        }
        let touched = state.touched();
        match touched.of::<crate::state::Members>() {
            Some(Rows::Whole) => return None,
            Some(Rows::Changed(written)) if written.values().any(|wrote| wrote.after.is_none()) => {
                return None;
            }
            Some(Rows::Changed(_)) | None => {}
        }
        let mut looked = Self {
            places: BTreeSet::new(),
            layers: BTreeSet::new(),
        };
        let named = [
            touched.layers_named::<crate::state::Volumes>()?,
            touched.layers_named::<Images>()?,
            touched.layers_named::<Taken>()?,
            touched.layers_named::<crate::state::Regions>()?,
            touched.layers_named::<Points>()?,
            touched.layers_named::<Carried>()?,
        ];
        for layer in named.into_iter().flatten() {
            let name = layer.name();
            looked.places.insert(PlaceKey::of(&name));
            looked.layers.insert(LayerKey::named(&name));
        }
        match touched.of::<crate::state::PoolPlaces>() {
            Some(Rows::Whole) => return None,
            Some(Rows::Changed(written)) => {
                for wrote in written.values() {
                    for placed in wrote.before.iter().chain(&wrote.after) {
                        if let Some(name) = layer_of(&placed.row) {
                            looked.places.insert(PlaceKey::of(name));
                            looked.layers.insert(LayerKey::named(name));
                        }
                    }
                }
            }
            None => {}
        }
        match touched.of::<Layers>() {
            Some(Rows::Whole) => return None,
            Some(Rows::Changed(written)) => looked.layers.extend(written.keys().cloned()),
            None => {}
        }
        Some(looked)
    }
}

/// Whether some row refers to the layer the places' index names `key`.
fn refers_to_place(derived: &Derived, key: &PlaceKey) -> bool {
    match key {
        PlaceKey::Unnamed => true,
        PlaceKey::Disk(name) => derived.refers_to(&LayerRef::Disk(name.clone())),
        PlaceKey::Memory(name) => derived.refers_to(&LayerRef::Memory(name.clone())),
        PlaceKey::State(point) => derived.refers_to(&LayerRef::State(point.clone())),
    }
}

/// Whether some row refers to the stored layer `layer` names.
fn refers_to_layer(derived: &Derived, layer: &proto::StoredLayerName) -> bool {
    LayerRef::of(layer).is_none_or(|layer| derived.refers_to(&layer))
}

/// The places to free: held or sealed for a layer nothing refers to, held
/// by a member gone or, below the ninth rules, for a disk layer; of the
/// layers `looked` names, or of every layer with places.
fn freed(state: &State, looked: Option<&Looked>) -> Vec<u64> {
    let ninth = crate::rules::ninth(state);
    let derived = state.derived();
    let members = state.table::<crate::state::Members>();
    let places = state.segments();
    let keys: Box<dyn Iterator<Item = &PlaceKey> + '_> = match looked {
        Some(looked) => Box::new(looked.places.iter()),
        None => Box::new(places.layers()),
    };
    keys.filter(|layer| !refers_to_place(derived, layer))
        .flat_map(|layer| places.on_key(layer))
        .filter(|(_, segment)| match &segment.r#use {
            Some(Use::Sealed(_)) => true,
            Some(Use::Held(held)) => held.layer.as_ref().is_some_and(|layer| {
                members.get(&held.by).is_none() || (!ninth && named_first(layer))
            }),
            Some(Use::Free(_)) | None => false,
        })
        .map(|(position, _)| position)
        .collect()
}

/// What to write to the stored layers nothing keeps (nothing refers to them
/// and no place is held for them), of those `looked` names or of every one,
/// in the order they stand, with whether one of them was whole.
fn layer_writes(state: &State, looked: Option<&Looked>) -> (Vec<LayerWrite>, bool) {
    let derived = state.derived();
    let places = state.segments();
    let table = state.table::<Layers>();
    let rows: Box<dyn Iterator<Item = &proto::StoredLayer> + '_> = match looked {
        Some(looked) => Box::new(table.in_order_of(&looked.layers)),
        None => Box::new(table.in_order()),
    };
    let mut written = Vec::new();
    let mut whole = false;
    for known in rows {
        let Some(layer) = known.layer.as_ref() else {
            written.push(LayerWrite::Delete(LayerKey::of(None)));
            continue;
        };
        if refers_to_layer(derived, layer) || places.has_layer(layer) {
            continue;
        }
        whole |= known.whole;
        match (known.here.is_empty(), known.whole) {
            (true, _) => written.push(LayerWrite::Delete(LayerKey::of(known.layer.as_ref()))),
            (false, true) => written.push(LayerWrite::NotWhole(LayerKey::of(known.layer.as_ref()))),
            (false, false) => {}
        }
    }
    (written, whole)
}

#[cfg(debug_assertions)]
thread_local! {
    /// Whether nothing was left to collect when the change being applied
    /// began: only then are the layers a change touched all it can leave.
    pub(crate) static COLLECTED_BEFORE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether nothing is left to collect in `state`.
#[cfg(debug_assertions)]
pub(crate) fn collected(state: &State) -> bool {
    freed(state, None).is_empty() && layer_writes(state, None).0.is_empty()
}

/// What the collection writes to a stored layer nothing keeps.
#[derive(Debug, PartialEq)]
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

/// Forgets which worker holds a point once the point is ready or gone.
pub(super) fn forget_point_on(state: &mut State) {
    if let (Some(points), Some(on)) = (
        super::written::<Points>(state),
        super::written::<PointsOn>(state),
    ) {
        let gone: Vec<String> = points
            .union(&on)
            .filter(|point| state.table::<PointsOn>().get(*point).is_some())
            .filter(|point| {
                !state
                    .table::<Points>()
                    .get(*point)
                    .is_some_and(|point| !point.ready)
            })
            .cloned()
            .collect();
        for point in gone {
            state.delete::<PointsOn>(&point);
        }
        return;
    }
    let points = state.table::<Points>();
    let gone: Vec<String> = state
        .table::<PointsOn>()
        .in_order()
        .filter(|on| points.get(&on.point).is_none_or(|point| point.ready))
        .map(|on| on.point.clone())
        .collect();
    for point in gone {
        state.delete::<PointsOn>(&point);
    }
}

/// Forgets the points taken that no point, machine or carry keeps: only
/// what was taken of a point with no row of its own can be. `carried` is
/// every hidden point something carries.
pub(super) fn forget_taken(state: &mut State, carried: &[String]) {
    let alone: Vec<String> = state.derived().unpointed().alone().cloned().collect();
    if alone.is_empty() {
        return;
    }
    let carried: HashSet<&str, Quickly> = carried.iter().map(String::as_str).collect();
    let made = state.table::<Machines>().clone();
    let moving = made.by::<crate::state::MachineMoving>(..).next().is_some();
    let gone: Vec<String> = state
        .table::<Taken>()
        .in_order_of(&alone)
        .filter(|taken| {
            !(carried.contains(taken.point.as_str())
                || (moving && taken.machine.is_empty())
                || (!taken.machine.is_empty() && made.get(&taken.machine).is_some())
                || made.count::<crate::state::MachineFrom>(&taken.point) > 0)
        })
        .map(|taken| taken.point.clone())
        .collect();
    for point in gone {
        state.delete::<Taken>(&point);
    }
}

/// Seals for `layer` the places `by` said it is done with: below the
/// ninth rules every place held for it, whoever holds it; from them only
/// those `by` itself holds.
pub fn seal(state: &mut State, layer: &proto::StoredLayerName, by: &str) {
    match crate::rules::ninth(state) {
        true => state.seal_layer_of(layer, by),
        false => state.seal_layer(layer),
    }
}
