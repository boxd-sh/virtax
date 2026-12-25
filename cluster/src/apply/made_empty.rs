//! The points a build before the mend of issue 2054 let become ready at the
//! tenth rules with a disk that holds nothing of its machine's disk: the
//! worker's word never named that disk's chain, its machine's disk unplugged
//! before the worker took the point. Read off an agreed state, changing
//! nothing; the `made_empty` example prints them.

use super::{blocks, volume};
use crate::state::{Points, State};
use proto::chain_layer::Is;
use virtax_cluster_proto as proto;

/// A ready point's disk that may hold nothing of its machine's disk.
#[derive(Debug, PartialEq, Eq)]
pub struct MadeEmpty {
    pub point: String,
    pub disk: String,
    /// The capture is still noted on the machine's disk, so the worker's
    /// word never named the chain: the disk surely holds nothing. Otherwise
    /// the disk merely has no frozen layer, which a disk whose machine's
    /// disk held nothing at the hold has too, and so does one whose
    /// machine's disk was removed after the unplug.
    pub sure: bool,
}

/// Every ready point's disk that may hold nothing of its machine's disk,
/// in the order the points are listed; none below the tenth rules.
pub fn listed(state: &State) -> Vec<MadeEmpty> {
    if !crate::rules::tenth(state) {
        return Vec::new();
    }
    let mut found = Vec::new();
    for point in state.table::<Points>().in_order() {
        if !point.ready || point.failed.is_some() {
            continue;
        }
        for disk in &point.disks {
            let sure = blocks(point.shape.as_ref())
                .find(|block| block.name == disk.name)
                .and_then(|block| volume(state, &block.disk))
                .is_some_and(|machine_disk| {
                    machine_disk
                        .captures
                        .iter()
                        .any(|capture| capture.disk == disk.disk)
                });
            let no_layer = volume(state, &disk.disk)
                .is_none_or(|volume| volume.chain.iter().all(|layer| layer.is() != Is::Frozen));
            if sure || no_layer {
                found.push(MadeEmpty {
                    point: point.id.clone(),
                    disk: disk.disk.clone(),
                    sure,
                });
            }
        }
    }
    found
}
