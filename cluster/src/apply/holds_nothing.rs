//! From the tenth rules, a frozen layer that holds nothing is taken out of
//! every chain: a disk reads the same without it, and a worker need not open,
//! follow or keep it. A worker says so from its storage server's word, and
//! at the raise the record takes out the layers it knows were never written.
//! A layer an image names stays, since the image names it to its next disk.
//! Nothing is freed here: a layer no chain names any more is given back as
//! any layer is once no worker's storage keeps it.

use super::{Applied, disk_layer, given, malformed, noted, proto, settle_points, whole_layer};
use crate::state::{Images, State, VolumeByLayer, Volumes};
use proto::chain_layer::Is;
use std::collections::BTreeSet;

/// A worker's word that the frozen layer `layer` holds nothing: taken only
/// of a layer the record has whole, and changing nothing for a layer no
/// chain names.
pub fn said(state: &mut State, layer: &str) -> Applied {
    given(layer, "the layer that holds nothing")?;
    let key = String::from(layer);
    let (mut live, mut frozen) = (false, false);
    for known in state
        .table::<Volumes>()
        .by::<VolumeByLayer>(key.clone()..=key.clone())
        .flat_map(|volume| volume.chain.iter())
        .filter(|known| known.layer == layer)
    {
        live |= known.is() == Is::Live;
        frozen |= known.is() == Is::Frozen;
    }
    if live {
        return Err(malformed("a layer that no volume has as its live layer"));
    }
    if !frozen {
        return noted();
    }
    if !whole_layer(state, &disk_layer(layer)) {
        return Err(malformed(
            "a layer the record has whole: a storage server tells it whole before it says it holds nothing",
        ));
    }
    taken_out(state, &BTreeSet::from([key]));
    noted()
}

/// At the raise to the tenth rules: every frozen layer that is whole with no
/// place in the pool, so was never written, is taken out of every chain.
pub fn at_the_raise(state: &mut State) {
    let never_written: BTreeSet<String> = state
        .table::<Volumes>()
        .scan(..)
        .flat_map(|volume| volume.chain.iter())
        .filter(|layer| layer.is() == Is::Frozen)
        .map(|layer| layer.layer.clone())
        .filter(|layer| {
            let name = disk_layer(layer);
            whole_layer(state, &name) && !super::pool::has_segments(state, &name)
        })
        .collect();
    taken_out(state, &never_written);
}

/// Takes each of `layers` out of every chain that has it frozen, but for a
/// layer an image names.
fn taken_out(state: &mut State, layers: &BTreeSet<String>) {
    let images = state.table::<Images>();
    let layers: BTreeSet<&String> = layers.iter().filter(|layer| !images.names(layer)).collect();
    let mut volumes: BTreeSet<String> = BTreeSet::new();
    for layer in &layers {
        volumes.extend(
            state
                .table::<Volumes>()
                .by::<VolumeByLayer>((*layer).clone()..=(*layer).clone())
                .map(|volume| volume.name.clone()),
        );
    }
    if volumes.is_empty() {
        return;
    }
    for volume in &volumes {
        state.update::<Volumes, _>(volume, |volume| {
            noted_as_left(volume, &layers);
            volume
                .chain
                .retain(|known| known.is() != Is::Frozen || !layers.contains(&known.layer));
        });
    }
    settle_points(state);
}

/// Notes on every capture `volume` waits for which of its frozen layers
/// leave it among `layers`, each with the frozen layer under it that stays.
fn noted_as_left(volume: &mut proto::Volume, layers: &BTreeSet<&String>) {
    if volume.captures.is_empty() {
        return;
    }
    let mut under = String::new();
    let mut left = Vec::new();
    for known in volume.chain.iter().filter(|known| known.is() == Is::Frozen) {
        if layers.contains(&known.layer) {
            left.push(proto::LeftLayer {
                layer: known.layer.clone(),
                under: under.clone(),
            });
        } else {
            under.clone_from(&known.layer);
        }
    }
    for capture in &mut volume.captures {
        capture.left.extend(left.iter().cloned());
    }
}

#[cfg(test)]
mod tests;
