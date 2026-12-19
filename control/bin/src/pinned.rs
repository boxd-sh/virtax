//! A disk or a point as the control API answers it: a pinned one with how
//! far the cluster has got with keeping it on its workers, which the record
//! keeps only the mark of.

use tonic::Status;
use virtax_cluster::apply::pin::{Thing, answered};
use virtax_cluster::proto::{Pin, change::Change, pin};
use virtax_cluster::state::State;
use virtax_machine::proto::{Disk, Point};

use crate::api::Api;

pub fn disk(state: &State, mut disk: Disk) -> Disk {
    if disk.pinned.is_some() {
        disk.pinned = answered(state, Thing::Disk(&disk.id));
    }
    disk
}

pub fn point(state: &State, mut point: Point) -> Point {
    if point.pinned.is_some() {
        point.pinned = answered(state, Thing::Point(&point.id));
    }
    point
}

/// The change that pins `thing` to `on`, or to every worker when `on` names
/// none, or pins it no longer; refused before it is proposed while the
/// cluster applies rules older than the ninth.
pub fn change(api: &Api, thing: pin::Thing, to: Option<Vec<String>>) -> Result<Change, Status> {
    let state = api.state();
    if !virtax_cluster::rules::ninth(&state) {
        return Err(api.rules_not_agreed(&state, virtax_cluster::rules::NINTH));
    }
    Ok(Change::Pin(Pin {
        thing: Some(thing),
        pinned: to.is_some(),
        to: to.unwrap_or_default(),
    }))
}

#[cfg(test)]
#[path = "pinned_tests.rs"]
mod tests;
