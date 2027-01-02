use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::Arc;

use virtax_storage::config::{PoolSource, Target};
use virtax_storage::engine::{
    self, AnyLayer, Asking, Engine, EngineConfig, EngineError, FilePool, LayerName,
    MemoryLayerName, NoSuchLayer, NoSuchPoint, NoSuchVolume, NodeName, PointId, PoolFull, PoolIo,
    PoolName, Segment, Told, VolumeName,
};
use virtax_storage::vhost::Room;

use crate::{
    Credentials, EmptyError, FinishError, ImageDigest, ImageError, ImageName, ImageSays, Public,
    Reach, Sink, UrlError, convert_at_most, empty, finish, finish_adds, from_url,
};

#[derive(Clone, PartialEq, Eq)]
pub enum Source {
    Empty {
        size: u64,
    },
    Image {
        image: ImageName,
        digest: ImageDigest,
        credentials: Option<Credentials>,
        size: u64,
        /// The architecture of the machine the disk is for, whose variant of
        /// the image it holds.
        architecture: crate::Architecture,
    },
    Url {
        url: String,
    },
}

/// How many times its size a disk's image may unpack to in all: every byte
/// of its layers read, decompressed and held to their diff ids, written or
/// not (what lies past a tar's end, files whited out after). Past it the
/// disk fails, saying so: a layer that unpacks for ever holds no worker's
/// image making.
pub const UNPACKED_MOST_TIMES: u64 = 16;

/// The least size of a disk made from an image. While a disk's size is still
/// being found from its image (it is 0), its layers unpack to at most
/// [`UNPACKED_MOST_TIMES`] this.
pub const LEAST_IMAGE_DISK: u64 = 10 << 30;

/// The most the layers of an image may unpack to for a disk of `size`, or
/// of `least` while its size is still being found.
fn unpacked_most(size: u64, least: u64) -> u64 {
    match size {
        0 => least,
        size => size,
    }
    .saturating_mul(UNPACKED_MOST_TIMES)
}

/// A URL said without its query, which may carry a secret.
impl std::fmt::Debug for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty { size } => f.debug_struct("Empty").field("size", size).finish(),
            Self::Image {
                image,
                digest,
                credentials,
                size,
                architecture,
            } => f
                .debug_struct("Image")
                .field("image", image)
                .field("digest", digest)
                .field("credentials", credentials)
                .field("size", size)
                .field("architecture", architecture)
                .finish(),
            Self::Url { url } => f
                .debug_struct("Url")
                .field("url", &crate::shown_url(url))
                .finish(),
        }
    }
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
    pub public: &'a Public,
    /// The room of the file system `scratch` is on: what is written there
    /// stops before it would leave less free than the worker keeps for
    /// itself ([`virtax_storage::vhost::reserve`]).
    pub room: &'a dyn Room,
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
    /// Whether the layer is still wanted: once it is not, the make ends at
    /// its next step, writing nothing more.
    fn wanted(&self) -> bool {
        true
    }

    /// Why the layer waits, or that it no longer does: a registry or a
    /// server that answered what may change is asked again, and meanwhile
    /// the disk says what it answered.
    fn waiting(&self, _why: Option<&str>) {}

    /// Every segment the record has at `on:at`, held or sealed, with the
    /// making node's grants still on their way: what a put refused there asks,
    /// before what an earlier life left there is written over.
    ///
    /// # Errors
    ///
    /// Why it could not be known.
    fn place(&self, on: &PoolName, at: u64) -> Result<Vec<Segment>, String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub layer: LayerName,
    pub says: Option<ImageSays>,
    pub size: u64,
    pub data: u64,
    /// Whether every thread of the make ended: no write of it waits for a
    /// block pool's answer. A bucket's put the make gave up on may still
    /// land after, and that is harmless: it carries its condition (on the
    /// object's tag, or that there is none) and the writing's own header, so
    /// once another holder has written the place it is refused, and if it
    /// lands first, that holder's first write finds a life before it.
    pub settled: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum MakeError {
    /// The worker's own disk cannot hold what the make writes as the
    /// worker stands: the make waits, asking again, saying so.
    #[error(transparent)]
    NeverFits(NeverFits),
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
    /// The layer is no longer wanted: the make ended. Whether every write
    /// of it ended (`settled`), or one may still reach the pool.
    #[error("the layer is no longer wanted: its make ended")]
    NotWanted { settled: bool },
    /// The make failed with a write of its layer that may still reach the
    /// pool.
    #[error("{0} (a write of the layer may still reach the pool)")]
    Unsettled(Box<MakeError>),
}

/// What the name of each make's directory in scratch begins with.
pub const SCRATCH_PREFIX: &str = "virtax-layer-";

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
        .prefix(SCRATCH_PREFIX)
        .tempdir_in(making.scratch)
        .map_err(MakeError::Scratch)?;
    let path = scratch.path().join("disk");
    if !hooks.wanted() {
        return Err(MakeError::NotWanted { settled: true });
    }
    // From the scratch's first byte to the import's last, one promise.
    let promise = Promise::new(making.scratch);
    let (says, size) = written_while_wanted(source, making, &path, &promise, hooks.as_ref())?;
    if !hooks.wanted() {
        return Err(MakeError::NotWanted { settled: true });
    }
    // What the import writes is the file's data, not its length: a disk's
    // file is as long as the disk and holds what was written into it.
    let data = allocated(&path).map_err(MakeError::Scratch)?;
    let cluster = Arc::new(Hooked {
        layer: layer.clone(),
        node: making.node.clone(),
        hooks: Arc::clone(&hooks),
    });
    let _made_here = MadeHere::begin(layer);
    // The pools are this program's, shared by every make at once: the holder
    // put on them answers for every layer being made on this node, so that a
    // make's put refused while another make goes on is answered as its own.
    // It is put before the engine, which puts none of its own.
    for (name, pool) in making.pools {
        let (cluster, node, name) = (Arc::clone(&cluster), making.node.clone(), name.clone());
        pool.held_by(Arc::new(move |at| {
            engine::holding(
                cluster.as_ref(),
                &node,
                &name,
                at,
                &|layer| matches!(layer, AnyLayer::Disk(made) if MadeHere::is(made)),
            )
        }));
    }
    let engine = Arc::new(Engine::new_over_held_pools(EngineConfig {
        node: making.node.clone(),
        local: scratch.path().join("engine"),
        pools: making.pools.clone(),
        chunk: engine::CHUNK,
        segment: engine::SEGMENT,
        cluster: Arc::clone(&cluster) as Arc<dyn engine::Cluster>,
        pieces: engine::PIECES,
    })?);
    let watching = ended_when_not_wanted(&engine, &hooks);
    let mut room = ImportRoom::new(data, &promise);
    let imported = engine.import_within(layer, &path, &mut |importing| {
        room.wait(importing, making, hooks.as_ref())
    });
    let watched = watching.done();
    let settled = engine.stop() && watched;
    drop(engine);
    if !hooks.wanted() {
        return Err(MakeError::NotWanted { settled });
    }
    let imported = match imported {
        Ok(imported) => imported,
        Err(error) if !settled => return Err(MakeError::Unsettled(Box::new(error.into()))),
        Err(error) => return Err(error.into()),
    };
    hooks.whole(layer);
    tracing::info!(%layer, size, data = imported.data, took = ?started.elapsed(), "a disk's layer was made");
    Ok(Made {
        layer: layer.clone(),
        says,
        size,
        data: imported.data,
        settled,
    })
}

/// What the import of a make's scratch file into the engine's log, on the
/// same file system, still writes is written only while that file system
/// keeps it above the room the worker keeps for itself: short of it, the
/// import waits, its disk saying so, until there is room or the layer is no
/// longer wanted.
struct ImportRoom<'a> {
    may_reach: u64,
    /// What the scratch file holds on the disk (its allocated blocks): all
    /// the import can write, whatever the file's length, which counts holes.
    data: u64,
    /// The make's promise, which its scratch made and the import takes over.
    promise: &'a Promise,
}

/// What each make's import in this program still has to write on the
/// worker's own disk, from its begin: an import begins only once all it
/// writes fits above what the worker keeps, beside what the others still
/// write, so that two imports never wait on each other at the reserve.
/// Keyed by the scratch dir the makes share, which lies on the disk they
/// share.
static PROMISED: std::sync::Mutex<BTreeMap<(std::path::PathBuf, u64), u64>> =
    std::sync::Mutex::new(BTreeMap::new());

/// Counts each promise made: a scratch file that looked at the room before
/// the last one looks again before it grows, never writing into what was
/// promised since.
static PROMISES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// What the file at `path` holds on the disk: its allocated blocks.
fn allocated(path: &Path) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(path)?.blocks().saturating_mul(512))
}

/// A make the worker's own disk cannot hold as the worker stands: it needs
/// `needs`, more than that disk of `total` can ever keep free above the
/// `keep` it keeps for itself (`kept_free`, of the disk's size). It waits,
/// saying so: only a larger disk lets it in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeverFits {
    pub node: String,
    pub needs: u64,
    pub total: u64,
    pub keep: u64,
}

impl std::fmt::Display for NeverFits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "its disk needs {}, more than the worker {}'s own disk can ever keep free ({} in all, {} kept for itself)",
            in_size(self.needs),
            self.node,
            in_size(self.total),
            in_size(self.keep)
        )
    }
}

impl std::error::Error for NeverFits {}

/// `bytes` of a layer to import, with room for what its log writes beside
/// them: a MiB and a sixty-fourth more.
fn with_slack(bytes: u64) -> u64 {
    bytes.saturating_add(bytes / 64).saturating_add(1 << 20)
}

/// One make's place among [`PROMISED`]: what its import still has to write,
/// promised by its scratch as the scratch grows and taken over by the import
/// as it begins, so that there is one count from the first byte written to
/// the last one imported. Let go when the make ends, whichever way.
pub(crate) struct Promise {
    id: u64,
    scratch: std::path::PathBuf,
}

impl Promise {
    pub(crate) fn new(scratch: &Path) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self {
            id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            scratch: scratch.to_path_buf(),
        }
    }

    /// What the other makes over the same scratch dir promised.
    fn others(&self, promised: &BTreeMap<(std::path::PathBuf, u64), u64>) -> u64 {
        promised_but(promised, &self.scratch, Some(self.id))
    }

    /// Promises `bytes`, the lock held; none when 0. A promise that grows is
    /// counted in [`PROMISES`], so that a scratch that looked before it looks
    /// again.
    fn set(&self, promised: &mut BTreeMap<(std::path::PathBuf, u64), u64>, bytes: u64) {
        let key = (self.scratch.clone(), self.id);
        let before = match bytes {
            0 => promised.remove(&key),
            bytes => promised.insert(key, bytes),
        };
        if before.unwrap_or(0) < bytes {
            PROMISES.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
    }

    /// Lets the promise go: the make's scratch was taken away.
    fn none(&self) {
        self.set(
            &mut PROMISED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            0,
        );
    }
}

impl Drop for Promise {
    fn drop(&mut self) {
        self.none();
    }
}

/// What the imports under way in this program over `scratch` still have to
/// write, but the one `except`.
fn promised_but(
    promised: &BTreeMap<(std::path::PathBuf, u64), u64>,
    scratch: &Path,
    except: Option<u64>,
) -> u64 {
    promised
        .iter()
        .filter(|((over, id), _)| over == scratch && Some(*id) != except)
        .map(|(_, bytes)| *bytes)
        .sum()
}

impl<'a> ImportRoom<'a> {
    fn new(data: u64, promise: &'a Promise) -> Self {
        Self {
            may_reach: 0,
            data,
            promise,
        }
    }

    fn wait(
        &mut self,
        importing: engine::ImportAt,
        making: &Making<'_>,
        hooks: &dyn ClusterHooks,
    ) -> Result<(), EngineError> {
        let at = importing.at;
        if at < self.may_reach {
            return Ok(());
        }
        let mut pause = FIRST_PAUSE;
        let (mut times, mut since) = (0, None);
        loop {
            let free = making.room.free().map_err(|source| EngineError::Io {
                what: String::from("looking at the room of the worker's own disk"),
                source,
            })?;
            let keep = virtax_storage::vhost::reserve(free.total);
            // What the import still writes: the file's data less what it has
            // written, never more than what is left of the file, with room
            // for what the log writes beside it (its segments' headers, its
            // map).
            let still = with_slack(
                self.data
                    .saturating_sub(importing.written)
                    .min(importing.size - at),
            );
            // Compared and promised under one lock: two imports that look at
            // once never both take the same room.
            let others = {
                let mut promised = PROMISED
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let others = self.promise.others(&promised);
                let spare = free.free.saturating_sub(keep).saturating_sub(others);
                if spare >= still {
                    self.promise.set(&mut promised, still);
                    drop(promised);
                    if since.is_some() {
                        hooks.waiting(None);
                    }
                    self.may_reach = at + ((spare - still) / 2).min(LOOK_EVERY);
                    return Ok(());
                }
                others
            };
            times += 1;
            let since = *since.get_or_insert_with(std::time::SystemTime::now);
            // The file stays on the disk while it is imported: it and what
            // the import still writes, more than the disk can ever keep free.
            let whole = self.data.saturating_add(still);
            let short = match whole > free.total.saturating_sub(keep) {
                true => NeverFits {
                    node: making.node.to_string(),
                    needs: whole,
                    total: free.total,
                    keep,
                }
                .to_string(),
                false => why_short(
                    &Short {
                        free: free.free,
                        keep,
                        needs: still,
                        promised: others,
                    },
                    &making.node,
                ),
            };
            let why = format!("{short}; {}", crate::asked_again(times, since, pause));
            tracing::warn!(%why, "a disk's layer is not imported now: it waits for room");
            hooks.waiting(Some(&why));
            let until = std::time::Instant::now() + pause;
            while std::time::Instant::now() < until {
                if !hooks.wanted() {
                    hooks.waiting(None);
                    return Err(EngineError::Stopped);
                }
                std::thread::sleep(pause.min(std::time::Duration::from_millis(100)));
            }
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    }
}

/// Stops `engine` as soon as the layer is no longer wanted, until it is told
/// the make is done: its asks for segments and its writes then end.
fn ended_when_not_wanted(engine: &Arc<Engine>, hooks: &Arc<dyn ClusterHooks>) -> Watching {
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (engine, hooks, ending) = (Arc::clone(engine), Arc::clone(hooks), Arc::clone(&done));
    let thread = std::thread::Builder::new()
        .name(String::from("make-watch"))
        .spawn(move || {
            while !ending.load(std::sync::atomic::Ordering::Acquire) {
                if !hooks.wanted() {
                    tracing::info!("the layer being made is no longer wanted: its make ends");
                    return engine.stop();
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            true
        })
        .ok();
    Watching { done, thread }
}

struct Watching {
    done: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<bool>>,
}

impl Watching {
    /// Ends the watch; whether, if it stopped the engine, every thread of it
    /// ended then (the stop after it waits again for any it left, and says
    /// so of them too).
    fn done(self) -> bool {
        self.done.store(true, std::sync::atomic::Ordering::Release);
        self.thread
            .is_none_or(|thread| thread.join().unwrap_or(false))
    }
}

/// The first pause before a registry or a server that answered what may
/// change is asked again, and the longest it grows to.
#[cfg(not(test))]
const FIRST_PAUSE: std::time::Duration = std::time::Duration::from_secs(1);
#[cfg(test)]
const FIRST_PAUSE: std::time::Duration = std::time::Duration::from_millis(50);
const LONGEST_PAUSE: std::time::Duration = std::time::Duration::from_secs(60);

/// A make's failure as the make that can never fit it is, when a write of
/// its scratch found so; else as it is.
fn as_never_fits(error: MakeError) -> MakeError {
    let (MakeError::Image(ImageError::Sink(io))
    | MakeError::Url(UrlError::Sink(io))
    | MakeError::Empty(EmptyError::Sink(io))
    | MakeError::Scratch(io)) = &error
    else {
        return error;
    };
    match io
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<NeverFits>())
    {
        Some(never) => MakeError::NeverFits(never.clone()),
        None => error,
    }
}

/// Whether `error` may go another way when what failed is asked again.
fn passing(error: &MakeError) -> bool {
    matches!(
        error,
        MakeError::Image(ImageError::Busy { .. })
            | MakeError::Url(UrlError::Busy { .. })
            | MakeError::NeverFits(_)
    ) || short(error).is_some()
}

/// The room the scratch file system was short of, when that stopped `error`'s
/// write.
fn short(error: &MakeError) -> Option<&Short> {
    let (MakeError::Image(ImageError::Sink(error))
    | MakeError::Url(UrlError::Sink(error))
    | MakeError::Empty(EmptyError::Sink(error))
    | MakeError::Scratch(error)) = error
    else {
        return None;
    };
    error.get_ref()?.downcast_ref::<Short>()
}

/// Why a make that waits waits, as its disk says it: a registry's or a
/// server's answer, or the room of the worker's own disk.
fn why_waiting(error: &MakeError, node: &NodeName) -> String {
    match short(error) {
        Some(short) => why_short(short, node),
        None => error.to_string(),
    }
}

fn why_short(short: &Short, node: &NodeName) -> String {
    let above = short.free.saturating_sub(short.keep);
    let said = format!(
        "its disk waits for room on the worker {node}'s own disk: it needs {}, and {} is free above the {} it keeps for itself",
        in_size(short.needs),
        in_size(above),
        in_size(short.keep),
    );
    match short.promised {
        0 => said,
        promised => format!(
            "{said}, of which {} is promised to the other disks being made there",
            in_size(promised)
        ),
    }
}

/// Bytes as the disk's words have them: in GiB to a tenth from a GiB, in
/// MiB under it.
fn in_size(bytes: u64) -> String {
    const MIB: u64 = 1 << 20;
    match bytes < (1 << 30) {
        true => format!("{} MiB", bytes.div_ceil(MIB)),
        false => in_gib(bytes),
    }
}

fn in_gib(bytes: u64) -> String {
    const GIB: u64 = 1 << 30;
    match bytes % GIB {
        0 => format!("{} GiB", bytes / GIB),
        rest => format!("{}.{} GiB", bytes / GIB, rest * 10 / GIB),
    }
}

/// The scratch file system had `free`, under the `keep` the worker keeps
/// for itself, when a write would have grown what is written there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the worker's own disk has {free} bytes free, under the {keep} it keeps for itself")]
pub struct Short {
    pub free: u64,
    pub keep: u64,
    /// What the write needed, and what was promised to the other makes'
    /// imports: 0 when none was.
    pub needs: u64,
    pub promised: u64,
}

/// How far a scratch file may grow after a look at its file system's room
/// before the next look: other writers share the file system.
const LOOK_EVERY: u64 = 64 << 20;

/// A scratch file that stops growing before its file system would have less
/// free than the worker keeps for itself, keeping room for it twice: once
/// here and once in the engine's local log as the make imports it. What an
/// image or a URL holds is not bounded by its disk's size, which follows
/// from it.
struct Kept<'a> {
    file: File,
    room: &'a dyn Room,
    /// The make's promise: the import to come of what the file holds.
    promise: &'a Promise,
    /// [`PROMISES`] when the room was last looked at.
    promises: u64,
    /// The bytes written into the file: what it holds, whatever its length.
    written: u64,
    /// How much it may hold before the room is looked at again: what its
    /// promise covers.
    may_hold: u64,
    /// The worker, for the words of a make that can never fit.
    node: &'a NodeName,
}

impl<'a> Kept<'a> {
    fn new(file: File, room: &'a dyn Room, promise: &'a Promise, node: &'a NodeName) -> Self {
        Self {
            file,
            room,
            promise,
            promises: 0,
            written: 0,
            may_hold: 0,
            node,
        }
    }
}

impl Sink for Kept<'_> {
    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        let len = bytes.len() as u64;
        let holds = self.written.saturating_add(len);
        let promises = PROMISES.load(std::sync::atomic::Ordering::Acquire);
        if holds > self.may_hold || promises != self.promises {
            let free = self.room.free()?;
            let keep = virtax_storage::vhost::reserve(free.total);
            // What it holds once this is written, and the import's copy of
            // it with its slack: more than the disk can ever keep free, and
            // it never fits.
            let can = free.total.saturating_sub(keep);
            let whole = holds.saturating_add(with_slack(holds));
            if whole > can {
                self.promise.none();
                return Err(io::Error::other(NeverFits {
                    node: self.node.to_string(),
                    needs: whole,
                    total: free.total,
                    keep,
                }));
            }
            let mut promised = PROMISED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // What is written here is written once more, all of it, as the
            // engine imports it to its local log on the same file system:
            // the room this write needs is its own bytes and the import of
            // all the file will then hold, beside what the other makes
            // promised. What it holds already is out of `free`.
            let others = self.promise.others(&promised);
            let spare = free.free.saturating_sub(keep).saturating_sub(others);
            let needs = len.saturating_add(with_slack(holds));
            if spare < needs {
                self.promise.set(&mut promised, 0);
                return Err(io::Error::new(
                    io::ErrorKind::StorageFull,
                    Short {
                        free: free.free,
                        keep,
                        needs,
                        promised: others,
                    },
                ));
            }
            // Promised ahead: the import of what it may write before it
            // looks again, which its own bytes and that import both fit.
            let ahead = ((spare - needs) / 3).min(LOOK_EVERY);
            self.promise
                .set(&mut promised, with_slack(holds.saturating_add(ahead)));
            drop(promised);
            self.may_hold = holds.saturating_add(ahead);
            self.promises = PROMISES.load(std::sync::atomic::Ordering::Acquire);
        }
        self.file.write_all_at(bytes, offset)?;
        self.written = holds;
        Ok(())
    }
}

/// What [`write`] makes of `source`, asked again, with a pause that grows,
/// while the registry or the server answers what may change and the layer is
/// still wanted; meanwhile `hooks` is told what it answered.
fn written_while_wanted(
    source: &Source,
    making: &Making<'_>,
    path: &Path,
    promise: &Promise,
    hooks: &dyn ClusterHooks,
) -> Result<(Option<ImageSays>, u64), MakeError> {
    let mut pause = FIRST_PAUSE;
    let mut waited = false;
    let (mut times, mut since) = (0, None);
    // What a make the worker's own disk could never hold needed: until the
    // disk could (only an operator changes what it keeps or its size), its
    // room alone is looked at, and nothing is fetched or written again.
    let mut never: Option<NeverFits> = None;
    let mut never_since: Option<std::time::Instant> = None;
    loop {
        if let Some(needed) = &never {
            // A URL may serve a smaller file since: fetched again, at most
            // once in a long while. An image is pinned by its digest, an
            // empty disk by its size.
            let stale = matches!(source, Source::Url { .. })
                && never_since
                    .is_some_and(|at: std::time::Instant| at.elapsed() >= NEVER_URL_AGAIN);
            let looked = making.room.free();
            let waits = match &looked {
                Ok(free) => {
                    let keep = virtax_storage::vhost::reserve(free.total);
                    (needed.needs > free.total.saturating_sub(keep) && !stale).then(|| {
                        NeverFits {
                            total: free.total,
                            keep,
                            ..needed.clone()
                        }
                        .to_string()
                    })
                }
                // Not looked at: it goes on waiting, saying why.
                Err(error) => Some(format!(
                    "its disk waits for room on the worker {}'s own disk, whose room cannot be looked at: {error}",
                    making.node
                )),
            };
            if let Some(still) = waits {
                times += 1;
                let since = *since.get_or_insert_with(std::time::SystemTime::now);
                let why = format!("{still}; {}", crate::asked_again(times, since, pause));
                tracing::warn!(%why, "a disk the worker's own disk cannot hold waits, writing nothing");
                hooks.waiting(Some(&why));
                waited = true;
                if !paused(hooks, jittered(pause, promise)) {
                    return Err(MakeError::NotWanted { settled: true });
                }
                pause = (pause * 2).min(LONGEST_PAUSE);
                continue;
            }
            never = None;
            never_since = None;
        }
        match write(source, making, path, promise, LEAST_IMAGE_DISK).map_err(as_never_fits) {
            Err(error) if passing(&error) => {
                times += 1;
                let since = *since.get_or_insert_with(std::time::SystemTime::now);
                let why = format!(
                    "{}; {}",
                    why_waiting(&error, &making.node),
                    crate::asked_again(times, since, pause)
                );
                // Taken away before the wait is said, its import to come
                // with it: a make that waits holds nothing of the disk.
                match std::fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(MakeError::Scratch(error)),
                }
                promise.none();
                tracing::warn!(%why, "what a disk is made of is not served now: it is asked again");
                hooks.waiting(Some(&why));
                waited = true;
                if let MakeError::NeverFits(needed) = &error {
                    never = Some(needed.clone());
                    never_since = Some(std::time::Instant::now());
                }
                if !paused(hooks, jittered(pause, promise)) {
                    return Err(MakeError::NotWanted { settled: true });
                }
                pause = (pause * 2).min(LONGEST_PAUSE);
            }
            written => {
                if waited {
                    hooks.waiting(None);
                }
                return written;
            }
        }
    }
}

/// How long a make a URL's file could never fit waits before the URL is
/// asked again, for a file it may serve smaller now.
#[cfg(not(test))]
const NEVER_URL_AGAIN: std::time::Duration = std::time::Duration::from_secs(600);
#[cfg(test)]
const NEVER_URL_AGAIN: std::time::Duration = std::time::Duration::from_secs(2);

/// `pause` with up to a quarter more, drawn from the clock and the make's
/// promise: two makes refused together do not ask again together, round
/// after round.
fn jittered(pause: std::time::Duration, promise: &Promise) -> std::time::Duration {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| u64::from(since.subsec_nanos()));
    let spread = u64::try_from(pause.as_nanos() / 4)
        .unwrap_or(u64::MAX)
        .max(1);
    let drawn = (nanos ^ promise.id.wrapping_mul(0x9E37_79B9_7F4A_7C15)) % spread;
    pause + std::time::Duration::from_nanos(drawn)
}

/// Waits `pause`, looking every tenth of a second whether the layer is
/// still wanted: false, its reason taken away, once it is not.
fn paused(hooks: &dyn ClusterHooks, pause: std::time::Duration) -> bool {
    let until = std::time::Instant::now() + pause;
    while std::time::Instant::now() < until {
        if !hooks.wanted() {
            hooks.waiting(None);
            return false;
        }
        std::thread::sleep(pause.min(std::time::Duration::from_millis(100)));
    }
    true
}

/// Writes the disk `source` makes at `path`; a disk still being sized from
/// its image unpacks as one of `least`.
pub(crate) fn write(
    source: &Source,
    making: &Making<'_>,
    path: &Path,
    promise: &Promise,
    least: u64,
) -> Result<(Option<ImageSays>, u64), MakeError> {
    let public = making.public;
    let file = File::create_new(path).map_err(MakeError::Scratch)?;
    let mut kept = Kept::new(file, making.room, promise, &making.node);
    match source {
        Source::Empty { size } => {
            empty(&mut kept)?;
            drop(kept);
            finish_within_room(path, *size, making, promise)?;
            finish(path, *size)?;
            finished_within_room(path, making, promise)?;
            Ok((None, length(path)?))
        }
        Source::Image {
            image,
            digest,
            credentials,
            size,
            architecture,
        } => {
            let reach = Reach::Public(public.clone());
            let converted = convert_at_most(
                image,
                digest,
                credentials.as_ref(),
                &reach,
                *architecture,
                path.parent().unwrap_or(path),
                unpacked_most(*size, least),
                &mut kept,
            )?;
            drop(kept);
            finish_within_room(path, *size, making, promise)?;
            finish(path, *size)?;
            finished_within_room(path, making, promise)?;
            Ok((Some(converted.says), length(path)?))
        }
        Source::Url { url } => {
            let started = std::time::Instant::now();
            let mut timed = Timed(&mut kept, std::time::Duration::ZERO);
            let bytes = from_url(url, public, &mut timed)?;
            let fetching_ms = started.elapsed().saturating_sub(timed.1).as_millis();
            let writing_ms = timed.1.as_millis();
            tracing::info!(
                bytes,
                fetching_ms,
                writing_ms,
                "a disk's bytes were fetched from its URL"
            );
            let size = bytes.next_multiple_of(SECTOR);
            kept.file.set_len(size).map_err(MakeError::Scratch)?;
            Ok((None, size))
        }
    }
}

/// Before `finish`, which writes to the file outside [`Kept`] (the file
/// system's checks, its grown metadata, its journal): what it will add
/// ([`finish_adds`]) and the import of all the file will then hold,
/// promised beside the others', so that `finish` never takes room promised
/// to another make nor the disk below what it keeps uncounted. Short of
/// room, it is short as a refused write is: the scratch is taken away, its
/// promise let go, and it is asked again.
fn finish_within_room(
    path: &Path,
    size: u64,
    making: &Making<'_>,
    promise: &Promise,
) -> Result<(), MakeError> {
    let holds = allocated(path).map_err(MakeError::Scratch)?;
    let adds = finish_adds(path, size)?;
    within_room(holds, adds, making, promise)
}

/// After `finish`: the file looked at as `Kept` looks at a write, all it now
/// holds and its import, beside the others' promises.
fn finished_within_room(
    path: &Path,
    making: &Making<'_>,
    promise: &Promise,
) -> Result<(), MakeError> {
    let holds = allocated(path).map_err(MakeError::Scratch)?;
    within_room(holds, 0, making, promise)
}

/// Whether a file that holds `holds` and will grow by `grows` more, and the
/// import of all of it with slack, fit the worker's own disk beside what the
/// other makes promised, looked at and promised under the promises' lock,
/// the disk read under it too: two makes that look at once see each other's
/// promise. Promised when it fits; short of room when it does not; never
/// fitting when the disk could never hold it.
fn within_room(
    holds: u64,
    grows: u64,
    making: &Making<'_>,
    promise: &Promise,
) -> Result<(), MakeError> {
    let will_hold = holds.saturating_add(grows);
    let needs = grows.saturating_add(with_slack(will_hold));
    let mut promised = PROMISED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let free = making.room.free().map_err(MakeError::Scratch)?;
    let keep = virtax_storage::vhost::reserve(free.total);
    let whole = will_hold.saturating_add(with_slack(will_hold));
    if whole > free.total.saturating_sub(keep) {
        promise.set(&mut promised, 0);
        return Err(MakeError::NeverFits(NeverFits {
            node: making.node.to_string(),
            needs: whole,
            total: free.total,
            keep,
        }));
    }
    let others = promise.others(&promised);
    let spare = free.free.saturating_sub(keep).saturating_sub(others);
    if spare < needs {
        promise.set(&mut promised, 0);
        return Err(MakeError::Scratch(io::Error::new(
            io::ErrorKind::StorageFull,
            Short {
                free: free.free,
                keep,
                needs,
                promised: others,
            },
        )));
    }
    promise.set(&mut promised, needs);
    Ok(())
}

struct Timed<'a, 'b>(&'a mut Kept<'b>, std::time::Duration);

impl Sink for Timed<'_, '_> {
    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        let started = std::time::Instant::now();
        let written = self.0.write_at(offset, bytes);
        self.1 += started.elapsed();
        written
    }
}

fn length(path: &Path) -> Result<u64, MakeError> {
    Ok(std::fs::metadata(path).map_err(MakeError::Scratch)?.len())
}

/// The layers being made on this node now, by every make at once, each with
/// how many makes of it go on: a layer made twice at once stays here until
/// both end.
static MADE_HERE: std::sync::Mutex<std::collections::BTreeMap<LayerName, usize>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// A layer marked as being made here while its make goes on.
pub(crate) struct MadeHere(LayerName);

impl MadeHere {
    pub(crate) fn begin(layer: &LayerName) -> Self {
        MADE_HERE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(layer.clone())
            .and_modify(|makes| *makes += 1)
            .or_insert(1);
        Self(layer.clone())
    }

    fn is(layer: &LayerName) -> bool {
        MADE_HERE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(layer)
    }
}

impl Drop for MadeHere {
    fn drop(&mut self) {
        let mut made = MADE_HERE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(makes) = made.get_mut(&self.0) {
            *makes -= 1;
            if *makes == 0 {
                made.remove(&self.0);
            }
        }
    }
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

    fn place(&self, on: &PoolName, at: u64) -> Result<Vec<Segment>, String> {
        self.hooks.place(on, at)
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
    #[error("cannot use the bucket of the pool volume {name}: {reason}")]
    Bucket { name: String, reason: String },
}

/// Opens the pool volumes the way the storage server's configuration names
/// them; a file stands in for a pool volume and is made as large as it says.
/// Each pool volume is connected on a thread of its own, all at once; the
/// first that fails, in name order, is the error.
pub fn open_pools(pools: &BTreeMap<String, PoolSource>) -> Result<Pools, PoolsError> {
    std::thread::scope(|scope| {
        let opening: Vec<_> = pools
            .iter()
            .map(|(name, source)| (name, scope.spawn(move || open_pool(name, source))))
            .collect();
        opening
            .into_iter()
            .map(|(name, opening)| {
                let opened = opening
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
                Ok((PoolName::from(name.as_str()), opened))
            })
            .collect()
    })
}

fn open_pool(name: &str, source: &PoolSource) -> Result<Arc<dyn PoolIo>, PoolsError> {
    let started = std::time::Instant::now();
    let opened: Arc<dyn PoolIo> = match source {
        PoolSource::File { path, size } => {
            Arc::new(FilePool::create(path, *size, FILE_BLOCK).map_err(|source| {
                PoolsError::File {
                    name: name.to_owned(),
                    path: path.clone(),
                    source,
                }
            })?)
        }
        PoolSource::Bucket(source) => Arc::new(
            virtax_bucket::open(source, virtax_storage::engine::SEGMENT).map_err(|reason| {
                PoolsError::Bucket {
                    name: name.to_owned(),
                    reason,
                }
            })?,
        ),
        PoolSource::Gcs(source) => Arc::new(
            virtax_bucket::open_gcs(source, virtax_storage::engine::SEGMENT).map_err(|reason| {
                PoolsError::Bucket {
                    name: name.to_owned(),
                    reason,
                }
            })?,
        ),
        PoolSource::Namespace { target, nguid } => Arc::new(
            virtax_pool::PoolVolume::connect(&namespace(target, nguid.0)).map_err(|error| {
                PoolsError::Namespace {
                    name: name.to_owned(),
                    reason: error.to_string(),
                }
            })?,
        ),
    };
    tracing::info!(pool = %name, size = opened.size(), took_ms = started.elapsed().as_millis(), "pool volume opened");
    Ok(opened)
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

#[cfg(test)]
mod made_here_tests {
    use super::*;

    #[test]
    fn a_layer_two_makes_make_here_is_made_here_until_both_have_ended() {
        let layer = LayerName::from("made-twice");
        let first = MadeHere::begin(&layer);
        let second = MadeHere::begin(&layer);
        drop(first);
        assert!(MadeHere::is(&layer), "the second make goes on");
        drop(second);
        assert!(!MadeHere::is(&layer));
    }
}

#[cfg(test)]
mod promise_tests {
    use super::*;

    /// No cluster: an import's room looks ask nothing of one.
    struct NoCluster;

    impl ClusterHooks for NoCluster {
        fn grant(&self, _: &LayerName) -> Result<Granted, NotGranted> {
            Err(NotGranted::Unanswered(String::from(
                "no cluster in this test",
            )))
        }

        fn whole(&self, _: &LayerName) {}

        fn place(&self, _: &PoolName, _: u64) -> Result<Vec<Segment>, String> {
            Err(String::from("no cluster in this test"))
        }
    }

    /// A worker's disk of 100 GiB with 20 GiB kept and `over` more free.
    struct Over(u64);

    impl Room for Over {
        fn free(&self) -> io::Result<virtax_storage::vhost::Free> {
            Ok(virtax_storage::vhost::Free {
                free: (20 << 30) + self.0,
                total: 100 << 30,
            })
        }
    }

    /// A worker's disk of 100 GiB that has free the 20 GiB it keeps and
    /// `over` more, less what the files in `dir` take (their blocks).
    struct Used {
        dir: std::path::PathBuf,
        over: u64,
    }

    impl Room for Used {
        fn free(&self) -> io::Result<virtax_storage::vhost::Free> {
            use std::os::unix::fs::MetadataExt;
            let taken: u64 = std::fs::read_dir(&self.dir)?
                .filter_map(Result::ok)
                .filter_map(|entry| entry.metadata().ok())
                .map(|found| found.blocks() * 512)
                .sum();
            Ok(virtax_storage::vhost::Free {
                free: ((20 << 30) + self.over).saturating_sub(taken),
                total: 100 << 30,
            })
        }
    }

    /// Wanted until told not: a make a test can end.
    #[derive(Default)]
    struct Ended(std::sync::atomic::AtomicBool);

    impl ClusterHooks for Ended {
        fn grant(&self, _: &LayerName) -> Result<Granted, NotGranted> {
            Err(NotGranted::Unanswered(String::from(
                "no cluster in this test",
            )))
        }

        fn whole(&self, _: &LayerName) {}

        fn wanted(&self) -> bool {
            !self.0.load(std::sync::atomic::Ordering::Acquire)
        }

        fn place(&self, _: &PoolName, _: u64) -> Result<Vec<Segment>, String> {
            Err(String::from("no cluster in this test"))
        }
    }

    /// Writes `len` bytes into `kept` from `at`, a MiB at a time: whether
    /// all were written, or the room refused one.
    fn written(kept: &mut Kept<'_>, at: u64, len: u64) -> bool {
        const MIB: u64 = 1 << 20;
        let piece = vec![7u8; MIB as usize];
        let mut done = 0;
        while done < len {
            let step = (len - done).min(MIB);
            if kept.write_at(at + done, &piece[..step as usize]).is_err() {
                return false;
            }
            done += step;
        }
        true
    }

    /// Two makes whose scratch files fit the room one beside the other and
    /// whose imports do not: A's scratch is whole, B's is written most of
    /// the way, A's import looks, B's is written through. Each scratch
    /// promises its import as it grows, so that B's scratch never takes
    /// what A's import needs: B's scratch is refused and taken away, as a
    /// make takes it away, and A's import begins. Neither waits on the other
    /// for good.
    #[test]
    fn a_scratch_never_takes_the_room_another_make_s_import_needs() {
        const MIB: u64 = 1 << 20;
        let directory = tempfile::tempdir().expect("a temporary directory");
        // Room above what is kept for both scratch files (16 MiB) and one
        // import with its slack (9.1 MiB), not for two.
        let room = Used {
            dir: directory.path().to_path_buf(),
            over: 24 * MIB + MIB / 2,
        };
        let node = NodeName::from("worker-1");
        let pools = Pools::new();
        let public = crate::tests::here();
        let making = Making {
            node: node.clone(),
            pools: &pools,
            scratch: directory.path(),
            public: &public,
            room: &room,
        };
        let (a, b) = (
            Promise::new(directory.path()),
            Promise::new(directory.path()),
        );
        let (a_path, b_path) = (directory.path().join("a"), directory.path().join("b"));
        let mut a_kept = Kept::new(File::create(&a_path).expect("a"), &room, &a, &node);
        assert!(written(&mut a_kept, 0, 8 * MIB), "A's scratch is whole");
        let mut b_kept = Kept::new(File::create(&b_path).expect("b"), &room, &b, &node);
        let mut b_stopped = !written(&mut b_kept, 0, 7 * MIB + MIB / 2);
        let taken_away = |stopped: bool| {
            if stopped {
                let _ = std::fs::remove_file(&b_path);
                b.none();
            }
        };
        taken_away(b_stopped);
        let ended = Ended::default();
        std::thread::scope(|scope| {
            let importing = scope.spawn(|| {
                ImportRoom::new(8 * MIB, &a).wait(
                    virtax_storage::engine::ImportAt {
                        at: 0,
                        size: 8 * MIB,
                        written: 0,
                    },
                    &making,
                    &ended,
                )
            });
            std::thread::sleep(std::time::Duration::from_millis(200));
            if !b_stopped {
                b_stopped = !written(&mut b_kept, 7 * MIB + MIB / 2, MIB / 2);
                taken_away(b_stopped);
            }
            let began = std::time::Instant::now();
            while !importing.is_finished() && began.elapsed() < std::time::Duration::from_secs(5) {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let waited_for_good = !importing.is_finished();
            ended.0.store(true, std::sync::atomic::Ordering::Release);
            let imported = importing.join().expect("A's import");
            assert!(
                !waited_for_good && imported.is_ok(),
                "A's import begins, B's scratch not in its way (B stopped: {b_stopped}): {imported:?}"
            );
        });
    }

    /// Two imports over one scratch dir of sparse files far longer than the
    /// room, on a disk with room above what it keeps for the data of one of
    /// them and not both: the first begins, promised its room; the second
    /// waits before it begins, and begins once the first has let its promise
    /// go.
    #[test]
    fn an_import_begins_only_with_room_beside_what_the_others_promised() {
        const MIB: u64 = 1 << 20;
        let directory = tempfile::tempdir().expect("a temporary directory");
        let pools = Pools::new();
        let public = crate::tests::here();
        let room = Over(12 * MIB);
        let making = Making {
            node: NodeName::from("worker-1"),
            pools: &pools,
            scratch: directory.path(),
            public: &public,
            room: &room,
        };
        // Files as a disk's are: as long as the disk (1 GiB), holding its
        // data (8 MiB).
        let at = virtax_storage::engine::ImportAt {
            at: 0,
            size: 1 << 30,
            written: 0,
        };
        let first_promise = Promise::new(directory.path());
        let mut first = ImportRoom::new(8 * MIB, &first_promise);
        first
            .wait(at, &making, &NoCluster)
            .expect("the first begins, its data fitting though its length does not");
        let begun = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let second = scope.spawn(|| {
                let second_promise = Promise::new(directory.path());
                let mut second = ImportRoom::new(8 * MIB, &second_promise);
                let waited = second.wait(at, &making, &NoCluster);
                begun.store(true, std::sync::atomic::Ordering::Release);
                waited
            });
            std::thread::sleep(std::time::Duration::from_millis(300));
            assert!(
                !begun.load(std::sync::atomic::Ordering::Acquire),
                "the second waits before it begins while the first's room is promised"
            );
            // The first's import ends: its promise is let go.
            first_promise.none();
            second
                .join()
                .expect("the second")
                .expect("and begins once the first let its promise go");
        });
    }
}
