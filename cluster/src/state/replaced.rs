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
