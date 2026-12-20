//! What each worker has of what is pinned to it, from the ninth rules.

use super::kinds::Feeds;
use super::table::{Field, Kind, NoIndexes};
use crate::proto;

/// What each worker last said it has of what is pinned to it, by worker: a
/// worker's first word puts its row last, every later one writes it in
/// place, and a worker that leaves takes it out (`apply::pin`).
pub struct PinsHeld;

impl Field for PinsHeld {
    const FIELD: &'static str = "pins_held";
    type Key = String;
    type Row = proto::PinnedSaid;
}

impl Kind for PinsHeld {
    type Indexes = NoIndexes;

    fn key(row: &proto::PinnedSaid) -> String {
        row.node.clone()
    }
}

impl Feeds for PinsHeld {}
