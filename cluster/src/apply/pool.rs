use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

use super::proto;
use proto::segment::Use;
use proto::stored_layer_name::Name;

fn layer_of(segment: &proto::Segment) -> Option<&proto::StoredLayerName> {
    match segment.r#use.as_ref()? {
        Use::Held(held) => held.layer.as_ref(),
        Use::Sealed(sealed) => sealed.layer.as_ref(),
        Use::Free(_) => None,
    }
}

pub fn has_segments(state: &proto::State, layer: &proto::StoredLayerName) -> bool {
    state
        .segments
        .iter()
        .any(|segment| layer_of(segment) == Some(layer))
}

pub fn point_known(state: &proto::State, point: &str) -> bool {
    state.points.iter().any(|known| known.id == point)
        || state.taken.iter().any(|taken| taken.point == point)
        || state.carried.values().any(|hidden| hidden == point)
}

pub(super) fn referenced(state: &proto::State, layer: &proto::StoredLayerName) -> bool {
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

pub fn release(state: &mut proto::State, layers: &[proto::StoredLayerName], release: Release) {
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

pub fn free(state: &mut proto::State, layer: &proto::StoredLayerName, release: Release) {
    for segment in &mut state.segments {
        let freed = match &segment.r#use {
            Some(Use::Sealed(sealed)) => sealed.layer.as_ref() == Some(layer),
            Some(Use::Held(held)) => {
                release == Release::HeldToo && held.layer.as_ref() == Some(layer)
            }
            Some(Use::Free(_)) | None => false,
        };
        if freed {
            segment.r#use = Some(Use::Free(proto::segment::Free {}));
        }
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

pub fn given_back(state: &mut proto::State, report: &proto::reported::GivenBack) -> super::Applied {
    for named in &report.segments {
        for segment in &mut state.segments {
            let theirs = segment.on == named.on
                && segment.at == named.at
                && matches!(
                    &segment.r#use,
                    Some(Use::Held(held)) if held.by == report.node && held.layer == report.layer
                );
            if theirs {
                segment.r#use = Some(Use::Free(proto::segment::Free {}));
            }
        }
    }
    Ok(super::Answer::of(&proto::Noted {}))
}

#[cfg(test)]
mod collect_oracle_tests;
#[cfg(test)]
mod given_back_tests;
#[cfg(test)]
mod local_tests;

/// What a worker's storage keeps after it started: a memory or state layer
/// the worker holds places for, that nothing refers to and that its storage
/// no longer keeps, will never be finished, and its places are free again.
/// Only the places granted by the worker's reports the cluster had agreed
/// when its storage told it are judged: a later grant may be of a layer the
/// storage began after it told.
pub fn local(state: &mut proto::State, by: &str, local: &proto::reported::Local) -> super::Applied {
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
    for segment in &mut state.segments {
        if let Some(Use::Held(held)) = &segment.r#use
            && held.by == by
            && (held.incarnation, held.sequence) <= (local.incarnation, local.sequence)
            && let Some(layer) = held.layer.as_ref()
            && matches!(layer.name, Some(Name::Memory(_) | Name::State(_)))
            && !referenced.holds(layer)
            && !kept.contains(layer)
        {
            segment.r#use = Some(Use::Free(proto::segment::Free {}));
        }
    }
    Ok(super::Answer::of(&proto::Noted {}))
}

pub fn collect(state: &mut proto::State) {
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
    let unready: HashSet<&str, Quickly> = state
        .points
        .iter()
        .filter(|point| !point.ready)
        .map(|point| point.id.as_str())
        .collect();
    state
        .point_on
        .retain(|point, _| unready.contains(point.as_str()));
    super::images::settle(state);
    super::images::forget_unmade(state);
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
    let mut last: Option<(proto::StoredLayerName, bool)> = None;
    let mut holds = |layer: &proto::StoredLayerName| match &last {
        Some((seen, held)) if seen == layer => *held,
        _ => {
            let held = referenced.holds(layer);
            last = Some((layer.clone(), held));
            held
        }
    };
    for segment in &mut state.segments {
        let free = match &segment.r#use {
            Some(Use::Sealed(sealed)) => sealed.layer.as_ref().is_some_and(|layer| !holds(layer)),
            Some(Use::Held(held)) => held.layer.as_ref().is_some_and(|layer| {
                !holds(layer) && (!members.contains(held.by.as_str()) || named_first(layer))
            }),
            Some(Use::Free(_)) | None => false,
        };
        if free {
            segment.r#use = Some(Use::Free(proto::segment::Free {}));
        }
    }
    let used = used(state, &referenced);
    let mut at = 0;
    state.layers.retain_mut(|known| {
        let used = used.get(at).copied().unwrap_or(false);
        at += 1;
        let Some(layer) = known.layer.as_ref() else {
            return false;
        };
        if used || referenced.holds(layer) {
            return true;
        }
        known.whole = false;
        !known.here.is_empty()
    });
}

/// For each of the state's layers, whether it is named, not referenced, and
/// still has a segment held or sealed for it; the segments are looked
/// through only for the layers that are not referenced.
fn used(state: &proto::State, referenced: &Referenced) -> Vec<bool> {
    let mut asked: HashMap<&proto::StoredLayerName, bool, Quickly> = state
        .layers
        .iter()
        .filter_map(|known| known.layer.as_ref())
        .filter(|layer| !referenced.holds(layer))
        .map(|layer| (layer, false))
        .collect();
    if !asked.is_empty() {
        for layer in state.segments.iter().filter_map(layer_of) {
            if let Some(found) = asked.get_mut(layer) {
                *found = true;
            }
        }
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

pub fn seal(state: &mut proto::State, layer: &proto::StoredLayerName) {
    for segment in &mut state.segments {
        if let Some(Use::Held(held)) = &segment.r#use
            && held.layer.as_ref() == Some(layer)
        {
            segment.r#use = Some(Use::Sealed(proto::segment::Sealed {
                layer: Some(layer.clone()),
            }));
        }
    }
}
