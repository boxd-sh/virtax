//! The frozen layers a merge replaced, from the seventeenth rules.

use super::derived::{Derived, LayerRef};
use super::kinds::Feeds;
use super::table::{Field, Kind};
use crate::proto;

/// The layers each merge replaced, by the merged layer: kept while a worker
/// that may still read them has not said it reads them no more, and taken
/// out at the last one's word or when the last one leaves
/// (`apply::merged`).
pub struct Replacements;

crate::index!(
    /// A row by the top layer of the run it replaced: a word that names that
    /// layer as a disk's top, from a worker that had not gone over to the
    /// merged layer yet, is read as the merged layer.
    pub ReplacedTop on Replacements: String = |row: &proto::Replaced| row.run.last().cloned()
);
crate::indexes!(pub ReplacedIndexes for Replacements { ReplacedTop });

impl Field for Replacements {
    const FIELD: &'static str = "replaced";
    type Key = String;
    type Row = proto::Replaced;
}

impl Kind for Replacements {
    type Indexes = ReplacedIndexes;

    fn key(row: &proto::Replaced) -> String {
        row.into.clone()
    }
}

/// A row refers to each layer of the run it replaced, so that their places
/// stay while it is kept.
impl Feeds for Replacements {
    fn feed(derived: &mut Derived, before: Option<&Self::Row>, after: Option<&Self::Row>) {
        let run = |row: Option<&proto::Replaced>| {
            row.into_iter()
                .flat_map(|row| row.run.iter())
                .map(|layer| LayerRef::Disk(layer.clone()))
                .collect::<Vec<_>>()
        };
        derived.layers.moved(run(before), run(after));
    }
}

/// The merges a worker claimed and has not said merged or given up, by the
/// merged layer (`apply::merged`): while one is kept no other worker merges
/// a layer of its run. A claim holds nothing of the pool and refers to no
/// layer: the places its worker holds for the merged layer are its own.
pub struct Mergings;

crate::index!(
    /// The claims by the worker that made them: a worker that leaves gives
    /// its claims up.
    pub MergingBy on Mergings: String = |row: &proto::Claimed| Some(row.by.clone())
);
crate::indexes!(pub MergingIndexes for Mergings { MergingBy });

impl Field for Mergings {
    const FIELD: &'static str = "mergings";
    type Key = String;
    type Row = proto::Claimed;
}

impl Kind for Mergings {
    type Indexes = MergingIndexes;

    fn key(row: &proto::Claimed) -> String {
        row.into.clone()
    }
}

impl Feeds for Mergings {}
