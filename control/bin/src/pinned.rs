//! A disk or a point as the control API answers it: a pinned one with how
//! far the cluster has got with keeping it on its workers, which the record
//! keeps only the mark of.

use tonic::Status;
use virtax_cluster::apply::pin::{Thing, answered};
use virtax_cluster::proto::{Pin, change::Change, pin};
use virtax_cluster::state::State;
use virtax_machine::proto::{Disk, Point};

use prost::Message;

use crate::api::Agrees;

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

/// Proposes that `thing` is pinned to `to`, or to every worker when `to`
/// names none, or, with no `to`, that it is pinned no longer; refused before
/// anything is proposed while the cluster applies rules older than the
/// ninth, naming the nodes among `controls` and the members that hold the
/// raise back.
pub async fn proposed<A: Message + Default + Send>(
    agrees: &impl Agrees,
    controls: &[String],
    thing: pin::Thing,
    to: Option<Vec<String>>,
) -> Result<A, Status> {
    let state = agrees.state();
    if !virtax_cluster::rules::ninth(&state) {
        return Err(crate::api::rules_not_agreed(
            &state,
            controls,
            virtax_cluster::rules::NINTH,
        ));
    }
    agrees
        .propose(Change::Pin(Pin {
            thing: Some(thing),
            pinned: to.is_some(),
            to: to.unwrap_or_default(),
        }))
        .await
}

#[cfg(test)]
#[path = "pinned_tests.rs"]
mod tests;
