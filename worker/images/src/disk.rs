use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;

use virtax_storage::config::{PoolSource, Target};
use virtax_storage::engine::{
    self, AnyLayer, Asking, Engine, EngineConfig, EngineError, FilePool, LayerName,
    MemoryLayerName, NoSuchLayer, NoSuchPoint, NoSuchVolume, NodeName, PointId, PoolFull, PoolIo,
    PoolName, Segment, Told, VolumeName,
};

use crate::{
    Credentials, EmptyError, FinishError, ImageError, ImageName, ImageSays, UrlError, convert,
    empty, finish, from_url,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Empty {
        size: u64,
    },
    Image {
        image: ImageName,
        credentials: Option<Credentials>,
        size: u64,
    },
    Url {
        url: String,
    },
}

pub type Pools = HashMap<PoolName, Arc<dyn PoolIo>>;

/// Where a layer is made: the node that holds the segments it is granted, the
/// pool volumes those segments are on, and a directory on a local file system
/// for the file e2fsprogs works on and for the engine's own copy of the layer.
/// Nothing is left in `scratch` afterwards.
pub struct Making<'a> {
    pub node: NodeName,
    pub pools: &'a Pools,
    pub scratch: &'a Path,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Granted {
    pub on: PoolName,
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotGranted {
    #[error("the pool has no free segment")]
    PoolFull,
    #[error("the cluster did not answer: {0}")]
    Unanswered(String),
}

/// What the worker does in the cluster while a layer is made. A segment that is
/// refused is asked for again until it is granted.
pub trait ClusterHooks: Send + Sync {
    /// A segment of the pool for `layer`, held by the making node until the
    /// layer is whole.
    fn grant(&self, layer: &LayerName) -> Result<Granted, NotGranted>;
    /// Every segment `layer` was granted is written and sealed: the layer is a
    /// frozen layer, whole in the pool.
    fn whole(&self, layer: &LayerName);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub layer: LayerName,
    pub says: Option<ImageSays>,
    pub size: u64,
    pub data: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum MakeError {
    #[error(transparent)]
    Image(#[from] ImageError),
    #[error(transparent)]
    Url(#[from] UrlError),
    #[error(transparent)]
    Empty(#[from] EmptyError),
    #[error(transparent)]
    Finish(#[from] FinishError),
    #[error("the scratch directory: {0}")]
    Scratch(#[source] io::Error),
    #[error("the layer was not written into the pool")]
    Engine(#[from] EngineError),
}

const SECTOR: u64 = 512;
const FILE_BLOCK: u32 = 4096;

/// Writes what `source` holds as the frozen layer `layer`, whole in the pool
/// once this returns. A disk from an image or an empty disk is a finished ext4
/// file system of its size; a disk from a URL is as large as what it serves,
/// up to a whole sector.
pub fn make(
    source: &Source,
    layer: &LayerName,
    making: &Making<'_>,
    hooks: Arc<dyn ClusterHooks>,
) -> Result<Made, MakeError> {
    let started = std::time::Instant::now();
    let scratch = tempfile::Builder::new()
        .prefix("virtax-layer-")
        .tempdir_in(making.scratch)
        .map_err(MakeError::Scratch)?;
    let path = scratch.path().join("disk");
    let (says, size) = write(source, &path)?;
    let engine = Engine::new(EngineConfig {
        node: making.node.clone(),
        local: scratch.path().join("engine"),
        pools: making.pools.clone(),
        chunk: engine::CHUNK,
        segment: engine::SEGMENT,
        cluster: Arc::new(Hooked {
            layer: layer.clone(),
            node: making.node.clone(),
            hooks: Arc::clone(&hooks),
        }),
    })?;
    let imported = engine.import(layer, &path);
    engine.stop();
    drop(engine);
    let imported = imported?;
    hooks.whole(layer);
    tracing::info!(%layer, size, data = imported.data, took = ?started.elapsed(), "a disk's layer was made");
    Ok(Made {
        layer: layer.clone(),
        says,
        size,
        data: imported.data,
    })
}

fn write(source: &Source, path: &Path) -> Result<(Option<ImageSays>, u64), MakeError> {
    let mut file = File::create_new(path).map_err(MakeError::Scratch)?;
    match source {
        Source::Empty { size } => {
            empty(&mut file)?;
            drop(file);
            finish(path, *size)?;
            Ok((None, length(path)?))
        }
        Source::Image {
            image,
            credentials,
            size,
        } => {
            let converted = convert(image, credentials.as_ref(), &mut file)?;
            drop(file);
            finish(path, *size)?;
            Ok((Some(converted.says), length(path)?))
        }
        Source::Url { url } => {
            let bytes = from_url(url, &mut file)?;
            let size = bytes.next_multiple_of(SECTOR);
            file.set_len(size).map_err(MakeError::Scratch)?;
            Ok((None, size))
        }
    }
}

fn length(path: &Path) -> Result<u64, MakeError> {
    Ok(std::fs::metadata(path).map_err(MakeError::Scratch)?.len())
}

struct Hooked {
    layer: LayerName,
    node: NodeName,
    hooks: Arc<dyn ClusterHooks>,
}

fn unasked<E>(what: &str) -> Asking<E> {
    Asking::Unanswered(format!("making a layer asks for no {what}"))
}

impl engine::Cluster for Hooked {
    fn volume(
        &self,
        _volume: &VolumeName,
    ) -> Result<(engine::Volume, Vec<Segment>), Asking<NoSuchVolume>> {
        Err(unasked("volume"))
    }

    fn segment(&self, layer: AnyLayer) -> Result<Segment, Asking<PoolFull>> {
        let AnyLayer::Disk(name) = &layer else {
            return Err(unasked("memory"));
        };
        if *name != self.layer {
            return Err(unasked("other layer"));
        }
        match self.hooks.grant(name) {
            Ok(granted) => Ok(Segment {
                on: granted.on,
                at: granted.at,
                usage: engine::Use::Held {
                    by: self.node.clone(),
                    layer,
                },
            }),
            Err(NotGranted::PoolFull) => Err(Asking::No(PoolFull)),
            Err(NotGranted::Unanswered(why)) => Err(Asking::Unanswered(why)),
        }
    }

    fn layer(&self, _layer: &MemoryLayerName) -> Result<Vec<Segment>, Asking<NoSuchLayer>> {
        Err(unasked("memory"))
    }

    fn state(&self, _point: &PointId) -> Result<Vec<Segment>, Asking<NoSuchPoint>> {
        Err(unasked("point's state"))
    }

    fn tell(&self, told: Told) {
        tracing::trace!(?told, "the engine told while making a layer");
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PoolsError {
    #[error("cannot open the pool volume {name} in the file {}", path.display())]
    File {
        name: String,
        path: std::path::PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot reach the pool volume {name}: {reason}")]
    Namespace { name: String, reason: String },
}

/// Opens the pool volumes the way the storage server's configuration names
/// them; a file stands in for a pool volume and is made as large as it says.
pub fn open_pools(pools: &BTreeMap<String, PoolSource>) -> Result<Pools, PoolsError> {
    pools
        .iter()
        .map(|(name, source)| {
            let opened: Arc<dyn PoolIo> = match source {
                PoolSource::File { path, size } => {
                    Arc::new(FilePool::create(path, *size, FILE_BLOCK).map_err(|source| {
                        PoolsError::File {
                            name: name.clone(),
                            path: path.clone(),
                            source,
                        }
                    })?)
                }
                PoolSource::Namespace { target, nguid } => Arc::new(
                    virtax_pool::PoolVolume::connect(&namespace(target, nguid.0)).map_err(
                        |error| PoolsError::Namespace {
                            name: name.clone(),
                            reason: error.to_string(),
                        },
                    )?,
                ),
            };
            Ok((PoolName::from(name.as_str()), opened))
        })
        .collect()
}

fn namespace(target: &Target, nguid: [u8; 16]) -> virtax_pool::Config {
    virtax_pool::Config {
        target: virtax_pool::Target {
            paths: target.paths.clone(),
            subsystem: target.subsystem.clone(),
            host_nqn: target.host_nqn.clone(),
            host_id: target.host_id.0,
        },
        nguid,
        connections: target.connections,
        timeout: target.timeout,
    }
}
