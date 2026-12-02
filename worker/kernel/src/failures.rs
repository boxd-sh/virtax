use std::io;

use virtax_machine::HostFile;

use crate::names::{BadName, MemoryLayerName, MemoryName, RegionName};

pub(crate) fn unknown(failure: u32) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the host module answered an unknown failure {failure}"),
    )
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("no such layer of memory")]
pub struct NoSuchLayer {
    pub layer: MemoryLayerName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("no such region")]
pub struct NoSuchRegion {
    pub region: RegionName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a layer of memory has this name already")]
pub struct LayerExists {
    pub layer: MemoryLayerName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("only a shared layer can be written out")]
pub struct NotShared {
    pub layer: MemoryLayerName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("regions still have the layer under them")]
pub struct LayerInUse {
    pub layer: MemoryLayerName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a vmm still has the memory the region is part of")]
pub struct RegionInUse {
    pub region: RegionName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("no such memory")]
pub struct NoSuchMemory {
    pub memory: MemoryName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the layer's pages are not all there yet")]
pub struct LayerIncomplete {
    pub layer: MemoryLayerName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExportFailure {
    #[error(transparent)]
    NoSuchLayer(NoSuchLayer),
    #[error(transparent)]
    NotShared(NotShared),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CreateFailure {
    #[error(transparent)]
    NoSuchLayer(NoSuchLayer),
    #[error(transparent)]
    LayerIncomplete(LayerIncomplete),
    #[error(transparent)]
    LayerExists(LayerExists),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FreezeFailure {
    #[error(transparent)]
    NoSuchRegion(NoSuchRegion),
    #[error(transparent)]
    LayerExists(LayerExists),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the layers do not lie one on the other in the region's chain")]
pub struct NotTogether {
    pub region: RegionName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MergeFailure {
    #[error(transparent)]
    NoSuchRegion(NoSuchRegion),
    #[error(transparent)]
    NoSuchLayer(NoSuchLayer),
    #[error(transparent)]
    LayerExists(LayerExists),
    #[error(transparent)]
    NotTogether(NotTogether),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemoveFailure {
    #[error(transparent)]
    NoSuchRegion(NoSuchRegion),
    #[error(transparent)]
    RegionInUse(RegionInUse),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WriteFailure {
    #[error(transparent)]
    NoSuchRegion(NoSuchRegion),
    #[error(transparent)]
    RegionInUse(RegionInUse),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ForgetFailure {
    #[error(transparent)]
    NoSuchLayer(NoSuchLayer),
    #[error(transparent)]
    LayerInUse(LayerInUse),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OutgoingFailure {
    #[error(transparent)]
    NoSuchLayer(NoSuchLayer),
    #[error(transparent)]
    NotShared(NotShared),
}

#[derive(Debug, thiserror::Error)]
pub enum Unencodable {
    #[error(transparent)]
    Name(#[from] BadName),
    #[error("a path of the host module is under 4096 bytes: {0}")]
    Path(HostFile),
    #[error("a region has at most 15 layers under it")]
    Deep,
}

#[derive(Debug, thiserror::Error)]
pub enum Error<F> {
    #[error(transparent)]
    Failed(F),
    #[error("the host module refused: {0}")]
    Host(#[from] io::Error),
}
