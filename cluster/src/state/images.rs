//! The images' layers, the disks being made and the workers' last told
//! reports, held as tables.

use super::derived::{Derived, LayerRef};
use super::kinds::Feeds;
use super::table::{Field, Kind, NoIndexes, Table};
use crate::proto;

/// The layer made of each image, by its digest: a disk resolved to a digest
/// no image has puts a new one last, and every other write is in place
/// (`apply::images`).
pub struct Images;

crate::index!(
    /// An image by the name of its layer: settling and giving up rename it,
    /// minting each name from the state's counter. Nothing refuses two images
    /// one name, so the image of a layer is the first in blob order.
    pub ImageByLayer on Images: String = |image: &proto::ImageLayer| Some(
        image.layer.clone()
    )
);
crate::indexes!(pub ImageIndexes for Images { ImageByLayer });

impl Field for Images {
    const FIELD: &'static str = "images";
    type Key = String;
    type Row = proto::ImageLayer;
}

impl Kind for Images {
    type Indexes = ImageIndexes;

    fn key(row: &proto::ImageLayer) -> String {
        row.digest.clone()
    }
}

/// An image refers to its layer, a disk layer, for as long as it is listed.
impl Feeds for Images {
    fn feed(derived: &mut Derived, before: Option<&Self::Row>, after: Option<&Self::Row>) {
        derived.layers.moved(
            before.map(|image| LayerRef::Disk(image.layer.clone())),
            after.map(|image| LayerRef::Disk(image.layer.clone())),
        );
    }
}

impl Table<Images> {
    /// The first image in blob order whose layer is `layer`.
    pub fn of_layer(&self, layer: &str) -> Option<&proto::ImageLayer> {
        let layer = layer.to_owned();
        self.by_in_order::<ImageByLayer>(layer.clone()..=layer)
            .next()
    }

    /// Whether an image's layer is `layer`.
    pub fn names(&self, layer: &str) -> bool {
        self.count::<ImageByLayer>(&layer.to_owned()) > 0
    }
}

/// The disks being made, by disk: a disk created puts its making last, a
/// resolve writes its digest in place, and a disk made, failed or removed
/// takes it out (`apply` and `apply::images`).
pub struct Makings;

crate::index!(
    /// A making by the digest its image was resolved to, "" until then: the
    /// first of a digest in blob order is the earliest made, which takes over
    /// making the image's layer when its maker goes.
    pub MakingByDigest on Makings: String = |making: &proto::Making| Some(
        making.digest.clone()
    )
);
crate::indexes!(pub MakingIndexes for Makings { MakingByDigest });

impl Field for Makings {
    const FIELD: &'static str = "making";
    type Key = String;
    type Row = proto::Making;
}

impl Kind for Makings {
    type Indexes = MakingIndexes;

    fn key(row: &proto::Making) -> String {
        row.disk.clone()
    }
}

impl Feeds for Makings {}

impl Table<Makings> {
    /// The makings resolved to `digest`, in blob order.
    pub fn of_digest<'a>(&'a self, digest: &str) -> impl Iterator<Item = &'a proto::Making> {
        let digest = digest.to_owned();
        self.by_in_order::<MakingByDigest>(digest.clone()..=digest)
    }

    /// Whether a making is resolved to `digest`.
    pub fn resolves(&self, digest: &str) -> bool {
        self.count::<MakingByDigest>(&digest.to_owned()) > 0
    }
}

/// The last report each node told the cluster, by node: a node's first
/// report puts its stamp last, every later one writes it in place, and a
/// node that leaves takes it out (`apply::order`).
pub struct ReportedUpTo;

impl Field for ReportedUpTo {
    const FIELD: &'static str = "reported";
    type Key = String;
    type Row = proto::ReportsUpTo;
}

impl Kind for ReportedUpTo {
    type Indexes = NoIndexes;

    fn key(row: &proto::ReportsUpTo) -> String {
        row.node.clone()
    }
}

impl Feeds for ReportedUpTo {}

impl Table<ReportedUpTo> {
    /// The incarnation and sequence of `node`'s last report applied.
    pub fn told(&self, node: &str) -> Option<(u64, u64)> {
        self.get(&node.to_owned())
            .map(|known| (known.incarnation, known.sequence))
    }
}

/// Lists in `state` the reported stamps `like` lists, in its order: for the
/// tests that compare two states but for the stamps a report wrote.
#[cfg(test)]
pub(crate) fn reported_as(state: &mut super::State, like: &super::State) {
    let nodes: Vec<String> = state
        .table::<ReportedUpTo>()
        .in_order()
        .map(|known| known.node.clone())
        .collect();
    for node in nodes {
        state.delete::<ReportedUpTo>(&node);
    }
    for known in like.table::<ReportedUpTo>().in_order() {
        let Ok(_) = state.put::<ReportedUpTo>(known.clone());
    }
}
