use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use super::cluster::{
    AnyLayer, Asking, LayerName, LiveLeft, LocalLayer, MemoryLayerName, PointId, PoolName, Segment,
    Told, Use, VolumeName,
};
use super::disk::{Chain, Disk};
use super::extents::ExtentMap;
use super::format::{BLOCK, BLOCK_U64, LayerState, MapHeader, Pushed, decode_extents, tag};
use super::layer::{
    Layer, Log, LogStats, Phase, keep_clean, newest_checkpoint, push, referenced, replay,
};
use super::place::{Found, PoolPlace, Stream};
use super::shared::Shared;
use super::store::{LayerStore, Opening, StoreError, escaped, unescaped};
use super::{EngineConfig, EngineError};

#[path = "follow.rs"]
mod follow;

pub use follow::{Followed, Released, Tail};

type Slot = Arc<Mutex<Option<Arc<Disk>>>>;

const CHUNKS_EVERY: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InUse {
    Served,
    Pushed,
    Saved,
    Brought,
}

impl fmt::Display for InUse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            InUse::Served => "served here",
            InUse::Pushed => "being pushed to the pool",
            InUse::Saved => "being saved to the pool",
            InUse::Brought => "being brought from the pool",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub layer: LocalLayer,
    pub by: InUse,
}

pub struct Engine {
    pub(super) shared: Arc<Shared>,
    volumes: Arc<Mutex<HashMap<VolumeName, Slot>>>,
    layers: Mutex<HashMap<LayerName, Arc<Layer>>>,
    followers: Mutex<HashMap<VolumeName, Arc<follow::Follower>>>,
    doors: Mutex<HashMap<LayerName, Arc<Mutex<()>>>>,
    pushing: Mutex<Vec<Arc<Layer>>>,
    forgetting: RwLock<()>,
    pub(super) memory_work: Mutex<HashMap<MemoryLayerName, InUse>>,
    pub(super) keeping: Mutex<BTreeSet<PointId>>,
    pub(super) saves: Mutex<HashMap<MemoryLayerName, Arc<super::memory::OneSave>>>,
    pub(super) tight: Arc<std::sync::atomic::AtomicBool>,
    pub(super) wanted: Arc<(Mutex<u64>, std::sync::Condvar)>,
}

impl From<StoreError> for EngineError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Pool(failure) => EngineError::Pool(failure),
            StoreError::Io { what, source } => EngineError::Io { what, source },
            StoreError::Stopped => EngineError::Stopped,
            other => EngineError::Invalid(other.to_string()),
        }
    }
}

impl Engine {
    /// How many pieces of memory exist now, and the most that were ever out at
    /// once: neither goes past the pieces the engine was given.
    pub fn pieces(&self) -> (usize, usize) {
        self.shared.pieces.counts()
    }

    pub fn new(config: EngineConfig) -> Result<Arc<Engine>, EngineError> {
        let EngineConfig {
            node,
            local,
            pools,
            chunk,
            segment,
            cluster,
            pieces,
        } = config;
        let valid = chunk >= BLOCK_U64
            && chunk.is_multiple_of(BLOCK_U64)
            && segment >= 4 * BLOCK_U64
            && segment.is_multiple_of(chunk);
        if !valid {
            return Err(EngineError::Invalid(format!(
                "chunks of {chunk} bytes in segments of {segment}: a chunk is a multiple of 4096 that divides a segment"
            )));
        }
        let layers_root = local.join("layers");
        let memory_root = local.join("memory");
        for dir in [&layers_root, &memory_root] {
            fs::create_dir_all(dir).map_err(|source| EngineError::Io {
                what: format!("creating {}", dir.display()),
                source,
            })?;
        }
        let pools = super::place::Pools::new(node, segment, pools)?;
        let tight = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = super::store::chunk_writer(Arc::clone(&tight));
        let volumes: Arc<Mutex<HashMap<VolumeName, Slot>>> = Arc::default();
        let engine = Arc::new(Engine {
            shared: Arc::new(Shared::new(
                layers_root,
                memory_root,
                pools,
                cluster,
                chunk,
                writer,
                super::pieces::Pieces::new(pieces.max(3), super::format::PIECE as usize),
            )),
            volumes: Arc::clone(&volumes),
            layers: Mutex::new(HashMap::new()),
            followers: Mutex::new(HashMap::new()),
            doors: Mutex::new(HashMap::new()),
            pushing: Mutex::new(Vec::new()),
            forgetting: RwLock::new(()),
            memory_work: Mutex::new(HashMap::new()),
            keeping: Mutex::new(BTreeSet::new()),
            saves: Mutex::new(HashMap::new()),
            tight,
            wanted: Arc::new((Mutex::new(0), std::sync::Condvar::new())),
        });
        let shared = Arc::clone(&engine.shared);
        engine
            .shared
            .spawn("virtax-chunks-log".to_owned(), move || {
                while !shared.pause(CHUNKS_EVERY) {
                    let disks: Vec<Arc<Disk>> = volumes
                        .lock()
                        .map(|volumes| volumes.values().cloned().collect::<Vec<Slot>>())
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|slot| slot.try_lock().ok()?.clone())
                        .collect();
                    for disk in disks {
                        disk.chunk_lines(true);
                    }
                }
            });
        engine.clear_dropped();
        engine.put_back_held()?;
        Engine::keep_room(&engine);
        Ok(engine)
    }

    fn slot(&self, volume: &VolumeName) -> Result<Slot, EngineError> {
        let mut volumes = self.volumes.lock().map_err(|_| EngineError::Stopped)?;
        Ok(Arc::clone(volumes.entry(volume.clone()).or_default()))
    }

    /// The warm volumes whose machine's writes have waited at least `long`
    /// for the live layer's log to come within its bound in the pool.
    pub fn waiting_volumes(&self, long: Duration) -> Vec<VolumeName> {
        let names: Vec<VolumeName> = self
            .volumes
            .lock()
            .map(|volumes| volumes.keys().cloned().collect())
            .unwrap_or_default();
        let mut waiting: Vec<VolumeName> = names
            .into_iter()
            .filter(|volume| {
                self.disk(volume)
                    .and_then(|disk| disk.chain().live.clone())
                    .is_some_and(|live| live.waiting_for(long))
            })
            .collect();
        waiting.sort();
        waiting
    }

    /// The volumes warm here, in order; none answered from a poisoned lock.
    pub fn warm_volumes(&self) -> Result<Vec<VolumeName>, crate::engine::Poisoned> {
        let mut warm: Vec<VolumeName> = self
            .volumes
            .lock()
            .map_err(|_| crate::engine::Poisoned("warm volumes"))?
            .keys()
            .cloned()
            .collect();
        warm.sort();
        Ok(warm)
    }

    /// The layer the writes of `volume`, warm here, go to.
    pub fn live_of(&self, volume: &VolumeName) -> Option<LayerName> {
        self.disk(volume)?
            .chain()
            .live
            .as_ref()
            .map(|live| live.name.clone())
    }

    pub fn disk(&self, volume: &VolumeName) -> Option<Arc<Disk>> {
        let slot = self.volumes.lock().ok()?.get(volume).cloned()?;
        slot.lock().ok()?.clone()
    }

    pub fn warm(&self, volume: &VolumeName) -> Result<Arc<Disk>, EngineError> {
        if self.shared.is_stopped() {
            return Err(EngineError::Stopped);
        }
        let opening = self.forgetting.read().map_err(|_| EngineError::Stopped)?;
        let slot = self.slot(volume)?;
        let mut slot = slot.lock().map_err(|_| EngineError::Stopped)?;
        if let Some(disk) = slot.as_ref() {
            return Ok(Arc::clone(disk));
        }
        let started = Instant::now();
        let (record, segments) = self.shared.cluster.volume(volume)?;
        if let Some(on) = &record.open
            && *on != self.shared.pools.node
        {
            return Err(EngineError::OpenElsewhere {
                volume: volume.clone(),
                on: on.clone(),
            });
        }
        let mut chain = record.chain.clone();
        if let Some(live) = &record.chain.live
            && self.froze_here(live, &segments)?
        {
            let fresh = fresh_live(volume);
            tracing::warn!(%volume, layer = %live, %fresh, "this worker froze the volume's live layer and the cluster did not hear of it; it is told again");
            self.shared.tell(Told::Frozen {
                volume: volume.clone(),
                live: fresh.clone(),
            });
            chain.frozen.push(live.clone());
            chain.live = Some(fresh);
        }
        let mut frozen = Vec::with_capacity(chain.frozen.len());
        for name in &chain.frozen {
            frozen.push(self.frozen_layer(name, &segments)?);
        }
        let live = match &chain.live {
            Some(name) => Some(self.live_layer(volume, name, record.left.as_ref(), &segments)?),
            None => None,
        };
        let extents: usize = frozen
            .iter()
            .chain(live.iter())
            .map(|layer| layer.extents())
            .sum();
        let disk = Arc::new(Disk::new(
            volume.clone(),
            record.size,
            Chain::new(live, frozen),
        ));
        tracing::info!(
            %volume,
            layers = disk.layers().len(),
            extents,
            took = ?started.elapsed(),
            "a volume is warm"
        );
        *slot = Some(Arc::clone(&disk));
        drop(slot);
        drop(opening);
        self.unfollow(volume);
        Ok(disk)
    }

    /// What the log of `name` holds, while this engine has the layer.
    pub fn log_stats(&self, name: &LayerName) -> Option<LogStats> {
        self.known(name).map(|layer| layer.stats())
    }

    fn known(&self, name: &LayerName) -> Option<Arc<Layer>> {
        self.layers.lock().ok()?.get(name).cloned()
    }

    fn remember(&self, layer: &Arc<Layer>) {
        if let Ok(mut layers) = self.layers.lock() {
            layers.insert(layer.name.clone(), Arc::clone(layer));
        }
    }

    fn start_pushing(&self, layer: &Arc<Layer>) {
        let before = self
            .pushing
            .lock()
            .map(|pushing| pushing.clone())
            .unwrap_or_default();
        let whole: Vec<*const Layer> = before
            .iter()
            .filter(|held| held.phase() == Phase::Whole)
            .map(Arc::as_ptr)
            .collect();
        if let Ok(mut pushing) = self.pushing.lock() {
            pushing.retain(|held| !whole.contains(&Arc::as_ptr(held)));
            pushing.push(Arc::clone(layer));
        }
        let shared = Arc::clone(&self.shared);
        let pushed = Arc::clone(layer);
        self.shared
            .spawn(format!("virtax-push-{}", layer.name), move || {
                virtax_pool::in_background(|| push(&shared, &pushed));
            });
        if layer.phase() == Phase::Live {
            let shared = Arc::clone(&self.shared);
            let cleaned = Arc::clone(layer);
            self.shared
                .spawn(format!("virtax-clean-{}", layer.name), move || {
                    keep_clean(&shared, &cleaned)
                });
        }
    }

    fn holds_all(&self, found: &Found) -> bool {
        found.held_elsewhere == 0 && found.sealed == 0
    }

    /// Whether this worker's local copy of layer `name` may be read as the
    /// layer: its record names the layer, and no segment of the layer's log
    /// in the pool was written by another node at or after where this copy
    /// began to be its own (`local_from`). A copy left from before another
    /// worker wrote the layer is never read; the layer is read from the pool.
    /// For a live layer, also nothing of the log in the pool from there on
    /// lies past this copy's last segment.
    fn local_store_fits(&self, name: &LayerName, found: &Found, live: bool) -> Result<(), String> {
        let dir = self.shared.layers_root.join(escaped(name.as_str()));
        let Some(state) = fs::read(dir.join("layer"))
            .ok()
            .and_then(|record| LayerState::decode(&record).ok())
            .filter(|state| state.layer == name.as_str() && state.segment == self.shared.segment)
        else {
            return Err("its record does not name this layer".to_owned());
        };
        let own_from = match state.local_from {
            u64::MAX => u64::MAX,
            from => from / self.shared.segment,
        };
        let here = self.shared.pools.node.as_str();
        if let Some((ordinal, writer)) = found
            .log_writers
            .iter()
            .find(|(ordinal, writer)| writer.as_str() != here && u64::from(**ordinal) >= own_from)
        {
            return Err(format!(
                "{writer} wrote segment {ordinal} of its log, at or after where this copy began to be this worker's own ({})",
                state.local_from
            ));
        }
        if !live {
            return Ok(());
        }
        let last_local = fs::read_dir(&dir).ok().and_then(|entries| {
            entries
                .filter_map(Result::ok)
                .filter_map(|entry| entry.file_name().to_str()?.parse::<u64>().ok())
                .max()
        });
        match found
            .log
            .keys()
            .map(|ordinal| u64::from(*ordinal))
            .filter(|ordinal| *ordinal >= own_from)
            .find(|ordinal| last_local.is_none_or(|last| *ordinal > last))
        {
            Some(ordinal) => Err(format!(
                "the pool has segment {ordinal} of its log, past this copy's last ({last_local:?})"
            )),
            None => Ok(()),
        }
    }

    /// Moves this worker's copy of live layer `name`, which may not be read
    /// as the layer, out of the way while the layer is read from the pool;
    /// none when this worker has no copy.
    fn hold(&self, name: &LayerName) -> Result<Option<std::path::PathBuf>, EngineError> {
        let dir = self.shared.layers_root.join(escaped(name.as_str()));
        if !dir.exists() {
            return Ok(None);
        }
        let holding = self.shared.layers_root.join(HELD);
        let held = holding.join(escaped(name.as_str()));
        fs::create_dir_all(&holding)
            .and_then(|()| fs::rename(&dir, &held))
            .map_err(|source| EngineError::Io {
                what: format!("holding {} aside", dir.display()),
                source,
            })?;
        Ok(Some(held))
    }

    /// Puts this worker's copy of `name` back where it was, as no layer was
    /// opened in its place.
    fn put_held_back(&self, name: &LayerName, held: &Path) -> Result<(), EngineError> {
        let dir = self.shared.layers_root.join(escaped(name.as_str()));
        fs::rename(held, &dir).map_err(|source| EngineError::Io {
            what: format!("putting {} back", dir.display()),
            source,
        })
    }

    /// Puts back, as this engine starts, every copy an open that a crash cut
    /// short left held aside, in place of whatever that open made from the
    /// pool: only an open holds a copy aside, and it puts it back or deletes
    /// it before it ends, so nothing else can have been made in its place.
    fn put_back_held(&self) -> Result<(), EngineError> {
        let holding = self.shared.layers_root.join(HELD);
        let entries = match fs::read_dir(&holding) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(source) => {
                return Err(EngineError::Io {
                    what: format!("listing {}", holding.display()),
                    source,
                });
            }
        };
        for entry in entries.filter_map(Result::ok) {
            let file = entry.file_name();
            let Some(name) = file.to_str().and_then(unescaped).map(LayerName::from) else {
                continue;
            };
            remove_dir(&self.shared.layers_root.join(&file), &name)?;
            tracing::warn!(layer = %name, "this worker's copy of a layer, held aside by an open a crash cut short, is put back");
            self.put_held_back(&name, &entry.path())?;
        }
        Ok(())
    }

    /// Deletes this worker's copy of `name` once the layer is opened from
    /// the pool in its place.
    fn drop_held(
        &self,
        name: &LayerName,
        held: std::path::PathBuf,
        why: Option<String>,
    ) -> Result<(), EngineError> {
        static DROPPED_HELD: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let aside = self.shared.layers_root.join(super::room::DROPPED);
        let away = aside.join(format!(
            "held-{}-{}",
            DROPPED_HELD.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            escaped(name.as_str())
        ));
        tracing::warn!(layer = %name, why, "this worker's copy of a layer is set aside, and the layer is read from the pool");
        match fs::create_dir_all(&aside).and_then(|()| fs::rename(&held, &away)) {
            Ok(()) => {
                super::room::deleted(&[away]);
                Ok(())
            }
            Err(error) => {
                tracing::warn!(layer = %name, %error, "this worker's copy of a layer cannot be set aside to be deleted; it is deleted where it is");
                fs::remove_file(held.join("layer"))
                    .or_else(|error| match error.kind() {
                        std::io::ErrorKind::NotFound => Ok(()),
                        _ => Err(error),
                    })
                    .and_then(|()| fs::remove_dir_all(&held))
                    .map_err(|source| EngineError::Io {
                        what: format!("deleting {}", held.display()),
                        source,
                    })
            }
        }
    }

    /// Refuses to make live layer `name` of `volume` here while a copy of it
    /// is held aside: only an open whose last step failed leaves one while
    /// the engine runs, and it is put back as the engine starts again, so
    /// nothing may be made or written in its place before then.
    pub(super) fn refuse_while_held(
        &self,
        volume: &VolumeName,
        name: &LayerName,
    ) -> Result<(), EngineError> {
        let held = self
            .shared
            .layers_root
            .join(HELD)
            .join(escaped(name.as_str()));
        if !held.exists() {
            return Ok(());
        }
        tracing::error!(%volume, layer = %name, "this worker's copy of a live layer is held aside by an open that did not finish; the layer is not opened here until the storage server starts again");
        Err(EngineError::Invalid(format!(
            "this worker's copy of live layer {name} of volume {volume} is held aside by an open that did not finish; it is opened here again once the storage server has started again"
        )))
    }

    /// Sets aside this worker's copy of `name` when it may not be read as the
    /// layer, so that the layer is opened from the pool.
    fn set_aside_unless_fits(
        &self,
        name: &LayerName,
        found: &Found,
        live: bool,
    ) -> Result<bool, EngineError> {
        if !LayerStore::exists(&self.shared.layers_root, name.as_str()) {
            return Ok(false);
        }
        let why = match self.local_store_fits(name, found, live) {
            Ok(()) => return Ok(true),
            Err(why) => why,
        };
        let dir = self.shared.layers_root.join(escaped(name.as_str()));
        let aside = self.shared.layers_root.join(super::room::DROPPED);
        static ASIDE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let away = aside.join(format!(
            "aside-{}-{}",
            ASIDE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            escaped(name.as_str())
        ));
        tracing::warn!(layer = %name, why, "this worker's copy of a layer is set aside, and the layer is read from the pool");
        fs::create_dir_all(&aside)
            .and_then(|()| fs::rename(&dir, &away))
            .map_err(|source| EngineError::Io {
                what: format!("setting aside {}", dir.display()),
                source,
            })?;
        super::room::deleted(&[away]);
        Ok(false)
    }

    /// Runs `open` for layer `name` while no other opening of that layer
    /// runs here: two volumes over the same layer warmed at once open it
    /// once, the second finding it known, and never write its local copy at
    /// the same time.
    fn opening<T>(&self, name: &LayerName, open: impl FnOnce() -> T) -> T {
        let door = {
            let mut doors = self.doors.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(doors.entry(name.clone()).or_default())
        };
        let opened = {
            let _open = door.lock().unwrap_or_else(PoisonError::into_inner);
            open()
        };
        let mut doors = self.doors.lock().unwrap_or_else(PoisonError::into_inner);
        if Arc::strong_count(&door) == 2 {
            doors.remove(name);
        }
        opened
    }

    fn frozen_layer(
        &self,
        name: &LayerName,
        segments: &[Segment],
    ) -> Result<Arc<Layer>, EngineError> {
        self.opening(name, || self.frozen_layer_once(name, segments))
    }

    fn frozen_layer_once(
        &self,
        name: &LayerName,
        segments: &[Segment],
    ) -> Result<Arc<Layer>, EngineError> {
        if let Some(layer) = self.known(name) {
            if layer.phase() == Phase::Live {
                return Err(EngineError::Invalid(format!(
                    "layer {name} is frozen in the volume's chain but still takes writes on this worker"
                )));
            }
            if layer.phase() == Phase::Whole {
                self.tell_whole_unless_agreed(name, segments);
            }
            return Ok(layer);
        }
        let any = AnyLayer::Disk(name.clone());
        let found = self.shared.pools.find_all(&any, segments)?;
        self.give_back_strays(name, &found);
        let end = found
            .log
            .keys()
            .next_back()
            .map_or(0, |last| (u64::from(*last) + 1) * self.shared.segment);
        if !found.map.is_empty()
            && let Some(layer) = self.whole_layer(name, &found, end)?
        {
            self.remember(&layer);
            self.tell_whole_unless_agreed(name, segments);
            return Ok(layer);
        }
        found.refuse_overwritten(&any)?;
        let mine = self.holds_all(&found);
        if self.set_aside_unless_fits(name, &found, true)? {
            let layer = self.recovered(name, &found, Phase::Sealed)?;
            self.remember(&layer);
            self.start_pushing(&layer);
            return Ok(layer);
        }
        if mine && !found.log.is_empty() {
            let layer = self.replayed(name, &found, end, Phase::Sealed)?;
            self.remember(&layer);
            self.start_pushing(&layer);
            return Ok(layer);
        }
        Err(EngineError::NotWhole(any))
    }

    /// Tells that layer `name`, whole in the pool, is whole when this storage
    /// server has not told it since it started and the cluster still has
    /// places held for it: its whole was told before and never agreed (the
    /// worker told stopped first), and nothing else lets go of those places.
    fn tell_whole_unless_agreed(&self, name: &LayerName, segments: &[Segment]) {
        if self.shared.told_whole(name) {
            return;
        }
        let any = AnyLayer::Disk(name.clone());
        let held: Vec<(&PoolName, u64)> = segments
            .iter()
            .filter(|segment| matches!(&segment.usage, Use::Held { layer, .. } if *layer == any))
            .map(|segment| (&segment.on, segment.at))
            .collect();
        if held.is_empty() {
            return;
        }
        tracing::warn!(layer = %name, ?held, "a layer whole in the pool still has places held for it: it is told whole again");
        self.shared.tell(Told::Whole(any));
    }

    /// Gives back the places the cluster holds by this worker for layer
    /// `name` that hold no header of it: grants whose header was never
    /// written, before a crash or because the write failed. Were they kept,
    /// sealing the layer would seal them for it, and a reader would find a
    /// place sealed for the layer that holds another.
    fn give_back_strays(&self, name: &LayerName, found: &Found) {
        if found.strays.is_empty() {
            return;
        }
        tracing::warn!(layer = %name, places = ?found.strays, "places granted to the layer hold no header of it; they are given back");
        self.shared.tell(Told::GivenBack {
            layer: AnyLayer::Disk(name.clone()),
            segments: found.strays.clone(),
        });
    }

    /// Gives back the places granted to a memory or state layer that its
    /// writing, now done, did not use.
    pub(super) fn give_back_unused(&self, layer: &AnyLayer, places: &[PoolPlace]) {
        if places.is_empty() {
            return;
        }
        let segments: Vec<(PoolName, u64)> = places
            .iter()
            .map(|place| (place.name.clone(), place.at))
            .collect();
        tracing::warn!(%layer, places = ?segments, "places granted to the layer that it did not use are given back");
        self.shared.tell(Told::GivenBack {
            layer: layer.clone(),
            segments,
        });
    }

    fn whole_layer(
        &self,
        name: &LayerName,
        found: &Found,
        end: u64,
    ) -> Result<Option<Arc<Layer>>, EngineError> {
        let layout = Stream {
            segment: self.shared.segment,
        };
        let mut head = vec![0; BLOCK];
        layout.read(&found.map, 0, &mut head)?;
        let header = match MapHeader::decode(&head) {
            Ok(header) if header.tag == tag(name.as_str()) => header,
            Ok(_) | Err(_) => {
                tracing::info!(layer = %name, "a frozen layer's map is not whole in the pool");
                return Ok(None);
            }
        };
        let body_len = header.stream_bytes() - BLOCK_U64;
        let mut body = vec![0; body_len as usize];
        let readable = layout.read(&found.map, BLOCK_U64, &mut body);
        let extents = match readable.map(|()| decode_extents(&header, &body)) {
            Ok(Ok(extents)) => extents,
            Ok(Err(error)) => {
                tracing::info!(layer = %name, %error, "a frozen layer's map is not whole in the pool");
                return Ok(None);
            }
            Err(EngineError::Invalid(why)) => {
                tracing::info!(layer = %name, why, "a frozen layer's map is not whole in the pool");
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if !found.overwritten.is_empty() {
            let missing: Vec<u32> = referenced(&extents, self.shared.segment)
                .into_iter()
                .filter(|ordinal| !found.log.contains_key(ordinal))
                .collect();
            if !missing.is_empty() {
                tracing::error!(layer = %name, overwritten = ?found.overwritten, ?missing, "a place sealed for the layer holds another layer, and the layer's map needs segments it does not find");
                found.refuse_overwritten(&AnyLayer::Disk(name.clone()))?;
            }
            tracing::error!(layer = %name, overwritten = ?found.overwritten, "places sealed for the layer hold another layer; the layer's map reaches none of them, so they are passed over");
        }
        self.set_aside_unless_fits(name, found, false)?;
        let store = LayerStore::open(
            &self.shared.layers_root,
            name.as_str(),
            self.shared.segment,
            self.shared.chunk,
            Opening::Pooled { end },
            self.shared.writer()?,
        )?
        .ok_or(EngineError::Stopped)?;
        for (ordinal, place) in &found.log {
            store.set_place(*ordinal, place.clone());
        }
        let log = Log {
            end: header.log_end,
            seq: header.next_seq,
            phase: Phase::Whole,
            ends: BTreeMap::new(),
            dirty: BTreeSet::new(),
            pushed: header.log_end,
            failure: None,
            dropped: false,
            released: false,
            quiet: false,
        };
        let layer = Layer::new(name.clone(), store, ExtentMap::from_extents(&extents), log);
        layer.set_map_places(found.map.clone());
        Ok(Some(layer))
    }

    fn recovered(
        &self,
        name: &LayerName,
        found: &Found,
        phase: Phase,
    ) -> Result<Arc<Layer>, EngineError> {
        let store = LayerStore::open(
            &self.shared.layers_root,
            name.as_str(),
            self.shared.segment,
            self.shared.chunk,
            Opening::Recover,
            self.shared.writer()?,
        )?
        .ok_or(EngineError::Stopped)?;
        for (ordinal, place) in &found.log {
            store.set_place(*ordinal, place.clone());
        }
        let layer_tag = tag(name.as_str());
        let newest = newest_checkpoint(
            Some(store.dir()),
            &found.checkpoint,
            self.shared.segment,
            layer_tag,
        );
        let replayed = replay(&store, layer_tag, newest.as_ref())?;
        let pooled = match store.local_from() {
            0 => BLOCK_U64,
            from => from + BLOCK_U64,
        };
        let mut ends = replayed.ends;
        let mut end = replayed.end;
        if let Some(own) = store.local_from().checked_sub(1).filter(|_| end < pooled) {
            ends.insert(store.ordinal(own), end);
            end = pooled;
        }
        let segment = self.shared.segment;
        if phase == Phase::Live && end % segment > BLOCK_U64 {
            let last = store.ordinal(end - 1);
            ends.insert(last, end);
            end = (u64::from(last) + 1) * segment + BLOCK_U64;
        }
        let pushed = fs::read(store.dir().join("pushed"))
            .ok()
            .and_then(|record| Pushed::decode(&record).ok())
            .filter(|marker| marker.tag == layer_tag)
            .map_or(pooled, |marker| marker.through.max(pooled))
            .max(replayed.from)
            .min(end);
        tracing::info!(layer = %name, end, batches = replayed.seq, from = replayed.from, pushed, "a layer's log was read back from this worker's disk");
        let log = Log {
            end,
            seq: replayed.seq,
            phase,
            ends,
            dirty: BTreeSet::new(),
            pushed,
            failure: None,
            dropped: false,
            released: false,
            quiet: false,
        };
        let from = replayed.from;
        let own = replayed.end > pooled;
        let layer = Layer::new(name.clone(), store, replayed.map, log);
        layer.set_map_places(found.map.clone());
        layer.set_checkpoints(&found.checkpoint, newest.as_ref(), from);
        if own {
            layer.opened_as_written_here();
        }
        Ok(layer)
    }

    fn replayed(
        &self,
        name: &LayerName,
        found: &Found,
        end: u64,
        phase: Phase,
    ) -> Result<Arc<Layer>, EngineError> {
        let store = LayerStore::open(
            &self.shared.layers_root,
            name.as_str(),
            self.shared.segment,
            self.shared.chunk,
            Opening::Fresh { local_from: end },
            self.shared.writer()?,
        )?
        .ok_or(EngineError::Stopped)?;
        for (ordinal, place) in &found.log {
            store.set_place(*ordinal, place.clone());
        }
        let newest = newest_checkpoint(
            None,
            &found.checkpoint,
            self.shared.segment,
            tag(name.as_str()),
        )
        .filter(|checkpoint| checkpoint.at <= end + BLOCK_U64);
        let replayed = match replay(&store, tag(name.as_str()), newest.as_ref()) {
            Ok(replayed) => replayed,
            Err(error) => {
                store.fetches_ended();
                return Err(error.into());
            }
        };
        tracing::info!(layer = %name, end = replayed.end, batches = replayed.seq, from = replayed.from, "a layer's log was read back from the pool");
        let from = replayed.from;
        let mut ends = replayed.ends;
        let (log_end, pushed) = match phase {
            Phase::Live if end > 0 => {
                let last = u32::try_from(end / self.shared.segment - 1).unwrap_or(u32::MAX);
                ends.insert(last, replayed.end.min(end));
                (end + BLOCK_U64, end + BLOCK_U64)
            }
            Phase::Live | Phase::Sealing | Phase::Sealed | Phase::Whole => {
                (replayed.end, replayed.end)
            }
        };
        let log = Log {
            end: log_end,
            seq: replayed.seq,
            phase,
            ends,
            dirty: BTreeSet::new(),
            pushed,
            failure: None,
            dropped: false,
            released: false,
            quiet: false,
        };
        let layer = Layer::new(name.clone(), store, replayed.map, log);
        layer.set_map_places(found.map.clone());
        layer.set_checkpoints(&found.checkpoint, newest.as_ref(), from);
        Ok(layer)
    }

    /// The live layer `name` of `volume`, opened here only when it has every
    /// batch the worker that had it `left` at a switch: a layer that has
    /// fewer is neither kept nor pushed nor cleaned here, so that nothing of
    /// it is written before the volume is opened.
    fn live_layer(
        &self,
        volume: &VolumeName,
        name: &LayerName,
        left: Option<&LiveLeft>,
        segments: &[Segment],
    ) -> Result<Arc<Layer>, EngineError> {
        self.opening(name, || self.live_layer_once(volume, name, left, segments))
    }

    fn live_layer_once(
        &self,
        volume: &VolumeName,
        name: &LayerName,
        left: Option<&LiveLeft>,
        segments: &[Segment],
    ) -> Result<Arc<Layer>, EngineError> {
        if let Some(layer) = self.known(name) {
            short_of_left(volume, &layer, left)?;
            return Ok(layer);
        }
        self.refuse_while_held(volume, name)?;
        let any = AnyLayer::Disk(name.clone());
        let found = self.shared.pools.find(&any, segments)?;
        if let Some(by) = found.map_writers.values().next() {
            tracing::error!(layer = %name, by, "a layer the volume's record has live is whole in the pool; it is not opened");
            return Err(EngineError::FrozenInPool {
                layer: name.clone(),
                by: by.clone(),
            });
        }
        let end = found
            .log
            .keys()
            .next_back()
            .map_or(0, |last| (u64::from(*last) + 1) * self.shared.segment);
        let fits = match LayerStore::exists(&self.shared.layers_root, name.as_str()) {
            true => self.local_store_fits(name, &found, true),
            false => Err("it has no record".to_owned()),
        };
        let held = match &fits {
            Ok(()) => None,
            Err(_) => self.hold(name)?,
        };
        let opened = match fits {
            Ok(()) => self.recovered(name, &found, Phase::Live),
            Err(_) if !found.log.is_empty() => self.replayed(name, &found, end, Phase::Live),
            Err(_) => self.fresh(name),
        };
        let refused = match &opened {
            Ok(layer) => short_of_left(volume, layer, left).err(),
            Err(_) => None,
        };
        let opened_from_pool = fits.is_err();
        match (&opened, &refused, held) {
            (Ok(_), None, Some(held)) => self.drop_held(name, held, fits.err())?,
            (Ok(layer), Some(_), held) if opened_from_pool => {
                layer.store.fetches_ended();
                remove_layer_dir(layer)?;
                if let Some(held) = held {
                    self.put_held_back(name, &held)?;
                }
            }
            (Err(_), _, Some(held)) => {
                remove_dir(&self.shared.layers_root.join(escaped(name.as_str())), name)?;
                self.put_held_back(name, &held)?;
            }
            _ => {}
        }
        let layer = opened?;
        if let Some(refused) = refused {
            return Err(refused);
        }
        if self.pushed_newest(&found) {
            layer.opened_as_written_here();
        }
        self.give_back_strays(name, &found);
        self.remember(&layer);
        self.start_pushing(&layer);
        Ok(layer)
    }

    /// Whether the newest segment of a layer's log in the pool is one this
    /// worker wrote.
    fn pushed_newest(&self, found: &Found) -> bool {
        found
            .log_writers
            .values()
            .next_back()
            .is_some_and(|by| by.as_str() == self.shared.pools.node.as_str())
    }

    /// Whether this worker wrote live layer `name`, found without opening it:
    /// its own copy here, fit to be read as the layer, holds batches past
    /// where it began to be this worker's own, or the newest of its log in
    /// the pool is this worker's.
    fn wrote_unopened(&self, name: &LayerName, segments: &[Segment]) -> Result<bool, EngineError> {
        let found = self
            .shared
            .pools
            .find(&AnyLayer::Disk(name.clone()), segments)?;
        if self.pushed_newest(&found) {
            return Ok(true);
        }
        if !LayerStore::exists(&self.shared.layers_root, name.as_str())
            || self.local_store_fits(name, &found, true).is_err()
        {
            return Ok(false);
        }
        let dir = self.shared.layers_root.join(escaped(name.as_str()));
        let Some(state) = fs::read(dir.join("layer"))
            .ok()
            .and_then(|record| LayerState::decode(&record).ok())
        else {
            return Ok(false);
        };
        if state.local_from == u64::MAX {
            return Ok(false);
        }
        let first_own = state.local_from / self.shared.segment;
        let own = fs::read_dir(&dir)
            .map(|entries| {
                entries.filter_map(Result::ok).any(|entry| {
                    entry
                        .file_name()
                        .to_str()
                        .and_then(|file| file.parse::<u64>().ok())
                        .is_some_and(|ordinal| ordinal >= first_own)
                        && entry.metadata().is_ok_and(|metadata| metadata.len() > 0)
                })
            })
            .unwrap_or(false);
        Ok(own)
    }

    /// Whether layer `name`, which the volume's record has live, is whole in
    /// the pool from a map this worker wrote: this worker froze it, and the
    /// cluster did not hear so.
    fn froze_here(&self, name: &LayerName, segments: &[Segment]) -> Result<bool, EngineError> {
        let found = self
            .shared
            .pools
            .find(&AnyLayer::Disk(name.clone()), segments)?;
        let here = self.shared.pools.node.as_str();
        Ok(!found.map_writers.is_empty()
            && found.map_writers.values().all(|by| by.as_str() == here))
    }

    pub(super) fn fresh_layer(&self, name: &LayerName) -> Result<Arc<Layer>, EngineError> {
        self.fresh(name)
    }

    pub(super) fn keep(&self, layer: &Arc<Layer>) {
        self.remember(layer);
    }

    fn fresh(&self, name: &LayerName) -> Result<Arc<Layer>, EngineError> {
        let store = LayerStore::open(
            &self.shared.layers_root,
            name.as_str(),
            self.shared.segment,
            self.shared.chunk,
            Opening::Fresh { local_from: 0 },
            self.shared.writer()?,
        )?
        .ok_or(EngineError::Stopped)?;
        let log = Log {
            end: BLOCK_U64,
            seq: 0,
            phase: Phase::Live,
            ends: BTreeMap::new(),
            dirty: BTreeSet::new(),
            pushed: BLOCK_U64,
            failure: None,
            dropped: false,
            released: false,
            quiet: false,
        };
        Ok(Layer::new(name.clone(), store, ExtentMap::default(), log))
    }

    pub fn freeze(&self, volume: &VolumeName, live: LayerName) -> Result<(), EngineError> {
        let _opening = self.forgetting.read().map_err(|_| EngineError::Stopped)?;
        let disk = self
            .disk(volume)
            .ok_or_else(|| EngineError::NotWarm(volume.clone()))?;
        let chain = disk.chain();
        let Some(old) = chain.live.clone() else {
            return Err(EngineError::NoLiveLayer(volume.clone()));
        };
        if old.is_released() {
            return Err(EngineError::Invalid(format!(
                "the live layer {} of volume {volume} is let go for a switch: it is taken back or given up, never frozen",
                old.name
            )));
        }
        if old.name == live {
            self.shared.tell(Told::Frozen {
                volume: volume.clone(),
                live,
            });
            return Ok(());
        }
        if self.known(&live).is_some() || chain.frozen.iter().any(|layer| layer.name == live) {
            return Err(EngineError::Invalid(format!(
                "layer {live} is already a layer on this worker and cannot be a new live layer"
            )));
        }
        let fresh = self.fresh(&live)?;
        let started = Instant::now();
        let mut frozen = chain.frozen.clone();
        frozen.push(Arc::clone(&old));
        disk.replace(Chain::new(Some(Arc::clone(&fresh)), frozen));
        let end = old.seal();
        let took = started.elapsed();
        self.remember(&fresh);
        self.start_pushing(&fresh);
        tracing::info!(%volume, frozen = %old.name, live = %live, end, ?took, "a volume's live layer is frozen");
        self.shared.tell(Told::Frozen {
            volume: volume.clone(),
            live,
        });
        old.sealed();
        Ok(())
    }

    pub fn grow(&self, volume: &VolumeName, size: u64) -> Result<bool, EngineError> {
        let Some(disk) = self.disk(volume) else {
            return Ok(false);
        };
        match disk.grow(size) {
            Ok(from) if from < size => {
                tracing::info!(%volume, from, to = size, "the volume grew");
                Ok(true)
            }
            Ok(_) => Ok(false),
            Err(from) => Err(EngineError::Invalid(format!(
                "volume {volume} is {from} bytes and does not shrink to {size}"
            ))),
        }
    }

    pub fn drop_volume(&self, volume: &VolumeName) -> Result<(), EngineError> {
        if self.disk(volume).is_none() {
            let (record, segments) = match self.shared.cluster.volume(volume) {
                Ok(found) => found,
                Err(Asking::No(_)) => {
                    self.shared.tell(Told::Dropped(volume.clone()));
                    return Ok(());
                }
                Err(Asking::Unanswered(why)) => return Err(EngineError::Unanswered(why)),
            };
            if let Some(live) = &record.chain.live
                && self.froze_here(live, &segments)?
            {
                let fresh = fresh_live(volume);
                tracing::warn!(%volume, layer = %live, %fresh, "this worker froze the volume's live layer and the cluster did not hear of it; it is told again");
                self.shared.tell(Told::Frozen {
                    volume: volume.clone(),
                    live: fresh,
                });
                self.shared.tell(Told::Dropped(volume.clone()));
                return Ok(());
            }
            let open_here = record.open.as_ref() == Some(&self.shared.pools.node);
            let left_here = record
                .chain
                .frozen
                .iter()
                .chain(&record.chain.live)
                .any(|layer| LayerStore::exists(&self.shared.layers_root, layer.as_str()));
            if !open_here || !left_here {
                if left_here {
                    tracing::info!(%volume, open = ?record.open, "a volume that is not open here is let go without opening it again");
                }
                self.shared.tell(Told::Dropped(volume.clone()));
                return Ok(());
            }
            let wrote = match &record.chain.live {
                Some(live) => self.wrote_unopened(live, &segments)?,
                None => false,
            };
            if !wrote {
                tracing::info!(%volume, live = ?record.chain.live, "a volume whose live layer this worker never wrote is let go as it is: it is not opened, and its live layer stays live in the pool as the worker that wrote it last left it");
                self.shared.tell(Told::Dropped(volume.clone()));
                return Ok(());
            }
            self.warm(volume)?;
        }
        if self
            .disk(volume)
            .and_then(|disk| disk.chain().live.clone())
            .is_some_and(|live| live.is_released())
        {
            tracing::warn!(%volume, "a volume let go for a switch is dropped: its live layer is given up as it is, never frozen, as another worker may write it now");
            return self.give_up_volume(volume);
        }
        if let Some(disk) = self.disk(volume)
            && let Some(live) = disk.chain().live.clone()
            && live.written()
        {
            if !live.written_here() {
                tracing::info!(%volume, live = %live.name, "a volume whose live layer this worker never wrote is let go as it is: never frozen here, its live layer stays live in the pool as the worker that wrote it last left it");
                self.release(volume, LETTING_GO_AS_IT_IS)?;
                return self.give_up_volume(volume);
            }
            self.freeze(volume, fresh_live(volume))?;
        }
        let slot = self
            .volumes
            .lock()
            .map_err(|_| EngineError::Stopped)?
            .remove(volume);
        let disk = slot.and_then(|slot| slot.lock().ok()?.take());
        if let Some(disk) = disk {
            disk.log_chunks();
            let chain = disk.chain();
            let layers: Vec<Arc<Layer>> = chain
                .live
                .iter()
                .chain(chain.frozen.iter().rev())
                .cloned()
                .collect();
            self.give_up_unused(&layers)?;
        }
        tracing::info!(%volume, "a volume is dropped from this worker");
        self.shared.tell(Told::Dropped(volume.clone()));
        Ok(())
    }

    pub(super) fn forgetting(&self) -> std::sync::RwLockWriteGuard<'_, ()> {
        self.forgetting
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn open_layers(&self) -> Vec<Arc<Layer>> {
        let mut open: Vec<Arc<Layer>> = self
            .layers
            .lock()
            .map(|layers| layers.values().cloned().collect())
            .unwrap_or_default();
        if let Ok(pushing) = self.pushing.lock() {
            open.extend(pushing.iter().cloned());
        }
        open.sort_by(|a, b| a.name.cmp(&b.name));
        open.dedup_by(|a, b| a.name == b.name);
        open
    }

    pub(super) fn layers_in_use(&self) -> BTreeSet<LayerName> {
        let slots: Vec<Slot> = self
            .volumes
            .lock()
            .map(|volumes| volumes.values().cloned().collect())
            .unwrap_or_default();
        let mut used: BTreeSet<LayerName> = slots
            .iter()
            .filter_map(|slot| slot.lock().ok()?.clone())
            .flat_map(|disk| {
                let chain = disk.chain();
                chain
                    .live
                    .iter()
                    .chain(&chain.frozen)
                    .map(|layer| layer.name.clone())
                    .collect::<Vec<_>>()
            })
            .collect();
        used.extend(self.followed_layers());
        used
    }

    /// Gives up each of `layers` that no volume here uses, once it is in the
    /// pool. Which are used is decided, and they are given up, with the
    /// engine's opening lock held for writing: no warm or follow opens a
    /// layer meanwhile, so none finds a layer of its own half removed from
    /// this worker's disk, or keeps one given up from under it.
    fn give_up_unused(&self, layers: &[Arc<Layer>]) -> Result<(), EngineError> {
        for layer in layers {
            self.settle_to_give_up(layer)?;
        }
        let _closing = self.forgetting.write().map_err(|_| EngineError::Stopped)?;
        let used = self.layers_in_use();
        for layer in layers {
            if !used.contains(&layer.name) {
                self.give_up(layer)?;
            }
        }
        Ok(())
    }

    fn settle_to_give_up(&self, layer: &Arc<Layer>) -> Result<(), EngineError> {
        let started = Instant::now();
        while !layer.settled(Instant::now() + Duration::from_secs(1)) {
            if self.shared.is_stopped() {
                return Err(EngineError::Stopped);
            }
            if started.elapsed() > Duration::from_secs(10)
                && let Some(failure) = layer.failure()
            {
                tracing::warn!(layer = %layer.name, %failure, "a dropped volume's layer is not in the pool yet");
            }
        }
        Ok(())
    }

    fn give_up(&self, layer: &Arc<Layer>) -> Result<(), EngineError> {
        let started = Instant::now();
        self.settle_to_give_up(layer)?;
        layer.dropped();
        layer.store.fetches_ended();
        if let Ok(mut layers) = self.layers.lock() {
            layers.remove(&layer.name);
        }
        if let Ok(mut pushing) = self.pushing.lock() {
            pushing.retain(|held| !Arc::ptr_eq(held, layer));
        }
        remove_layer_dir(layer)?;
        tracing::info!(layer = %layer.name, took = ?started.elapsed(), "a layer is in the pool and given up here");
        Ok(())
    }

    /// Every layer this worker keeps or is putting into the pool. The saves
    /// and keeps under way are read before what is on this worker's disk, so
    /// a layer whose first place was asked for before the call is among them.
    pub fn in_hand(&self) -> Result<Vec<AnyLayer>, EngineError> {
        self.tell_in_hand(|layers| layers)
    }

    /// Hands [`Engine::in_hand`] to `tell` while no save or keep can begin,
    /// so that a layer missing from it asks for its first place only after
    /// `tell` has returned.
    pub fn tell_in_hand<T>(&self, tell: impl FnOnce(Vec<AnyLayer>) -> T) -> Result<T, EngineError> {
        let work = self.memory_work.lock().map_err(|_| EngineError::Stopped)?;
        let keeping = self.keeping.lock().map_err(|_| EngineError::Stopped)?;
        let mut layers: Vec<AnyLayer> = work.keys().cloned().map(AnyLayer::Memory).collect();
        layers.extend(keeping.iter().cloned().map(AnyLayer::State));
        layers.extend(self.local_layers()?.into_iter().map(AnyLayer::from));
        let mut seen = HashSet::new();
        layers.retain(|layer| seen.insert(layer.clone()));
        Ok(tell(layers))
    }

    pub fn local_layers(&self) -> Result<Vec<LocalLayer>, EngineError> {
        let mut local: Vec<LocalLayer> = kept_names(&self.shared.layers_root)?
            .into_iter()
            .map(|name| LocalLayer::Disk(LayerName::from(name)))
            .collect();
        let mut memory: Vec<String> = kept_names(&self.shared.memory_root)?;
        memory.dedup();
        local.extend(
            memory
                .into_iter()
                .filter_map(|name| MemoryLayerName::try_from(name).ok())
                .map(LocalLayer::Memory),
        );
        Ok(local)
    }

    pub fn forget(&self, layers: &[LocalLayer]) -> Result<Vec<Refused>, EngineError> {
        let _forgetting = self.forgetting.write().map_err(|_| EngineError::Stopped)?;
        let served = self.layers_in_use();
        let pushed: BTreeSet<LayerName> = self.left_to_push().into_iter().collect();
        let mut refused = Vec::new();
        for layer in layers {
            let by = match layer {
                LocalLayer::Disk(name) if served.contains(name) => Some(InUse::Served),
                LocalLayer::Disk(name) if pushed.contains(name) => Some(InUse::Pushed),
                LocalLayer::Disk(name) => {
                    self.forget_disk(name)?;
                    None
                }
                LocalLayer::Memory(name) => self.forget_memory(name)?,
            };
            match by {
                Some(by) => {
                    tracing::info!(%layer, %by, "a layer the cluster has forgotten is still in use here");
                    refused.push(Refused {
                        layer: layer.clone(),
                        by,
                    });
                }
                None => {
                    tracing::info!(%layer, "a layer the cluster has forgotten is forgotten here")
                }
            }
        }
        Ok(refused)
    }

    fn forget_disk(&self, name: &LayerName) -> Result<(), EngineError> {
        let known = self
            .layers
            .lock()
            .map_err(|_| EngineError::Stopped)?
            .remove(name);
        let Some(layer) = known else {
            return remove_dir(&self.shared.layers_root.join(escaped(name.as_str())), name);
        };
        layer.dropped();
        layer.store.fetches_ended();
        if let Ok(mut pushing) = self.pushing.lock() {
            pushing.retain(|held| !Arc::ptr_eq(held, &layer));
        }
        remove_layer_dir(&layer)
    }

    pub fn write_out(&self) {
        let layers: Vec<Arc<Layer>> = self
            .layers
            .lock()
            .map(|layers| layers.values().cloned().collect())
            .unwrap_or_default();
        for layer in layers {
            if let Err(error) = layer.sync() {
                tracing::warn!(layer = %layer.name, %error, "a layer was not written out to this worker's disk");
            }
        }
    }

    pub fn left_to_push(&self) -> Vec<LayerName> {
        self.pushing
            .lock()
            .map(|pushing| {
                pushing
                    .iter()
                    .filter(|layer| !layer.in_the_pool())
                    .map(|layer| layer.name.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn is_tight(&self) -> bool {
        self.tight.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn settle(&self, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        let pushing = self
            .pushing
            .lock()
            .map(|pushing| pushing.clone())
            .unwrap_or_default();
        pushing.iter().all(|layer| layer.settled(until))
    }

    /// Stops once everything written is in the pool, or `deadline` has
    /// passed; answers whether everything is in the pool. What is not stays
    /// on this worker's disk and is pushed when the layer is opened again.
    pub fn push_then_stop(&self, deadline: Duration) -> bool {
        let started = Instant::now();
        let pushed = self.settle(deadline);
        match pushed {
            true => {
                tracing::info!(took = ?started.elapsed(), "everything written is in the pool; the engine stops")
            }
            false => {
                let unpushed: Vec<(LayerName, u64)> = self
                    .pushing
                    .lock()
                    .map(|pushing| {
                        pushing
                            .iter()
                            .map(|layer| (layer.name.clone(), layer.unpushed()))
                            .filter(|(_, unpushed)| *unpushed > 0)
                            .collect()
                    })
                    .unwrap_or_default();
                tracing::warn!(
                    ?deadline,
                    ?unpushed,
                    "the engine stops with layers not yet in the pool; they are pushed when opened here again"
                );
            }
        }
        self.stop();
        pushed
    }

    pub fn stop(&self) {
        self.shared.halt();
        let pushing = self
            .pushing
            .lock()
            .map(|pushing| pushing.clone())
            .unwrap_or_default();
        for layer in &pushing {
            layer.wake();
        }
        self.shared.join();
    }
}

const WRITING: &str = ".new";
/// How long a live layer this worker never wrote may take to be quiet before
/// it is let go as it is.
const LETTING_GO_AS_IT_IS: Duration = Duration::from_secs(30);
/// Where a copy of a live layer that may not be read as the layer waits while
/// the layer is read from the pool, until the layer is opened in its place.
const HELD: &str = "%held";

fn kept_names(root: &Path) -> Result<Vec<String>, EngineError> {
    let entries = fs::read_dir(root).map_err(|source| EngineError::Io {
        what: format!("listing {}", root.display()),
        source,
    })?;
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file = entry.file_name().into_string().ok()?;
            unescaped(file.strip_suffix(WRITING).unwrap_or(&file))
        })
        .collect();
    names.sort();
    Ok(names)
}

fn remove_dir(dir: &Path, name: &LayerName) -> Result<(), EngineError> {
    match fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(EngineError::Io {
            what: format!("removing layer {name} from this worker's disk"),
            source,
        }),
    }
}

/// Refuses live layer `layer` of `volume` when it has fewer batches than the
/// worker that had it `left` at a switch.
fn short_of_left(
    volume: &VolumeName,
    layer: &Layer,
    left: Option<&LiveLeft>,
) -> Result<(), EngineError> {
    let Some(left) = left.filter(|left| left.layer == layer.name) else {
        return Ok(());
    };
    let read = layer.next_seq();
    if read >= left.sequence {
        return Ok(());
    }
    tracing::error!(%volume, layer = %left.layer, read, left = left.sequence, end = left.end, "the pool has less of a live layer than the worker that had it left at a switch; the volume is not opened");
    Err(EngineError::Invalid(format!(
        "the pool has live layer {} of volume {volume} up to batch {read}, and the worker that had it left it at batch {} (at {})",
        left.layer, left.sequence, left.end
    )))
}

fn fresh_live(volume: &VolumeName) -> LayerName {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    LayerName::from(format!("{volume}.{nanos:x}"))
}

fn remove_layer_dir(layer: &Layer) -> Result<(), EngineError> {
    let mut tries = 0;
    loop {
        match fs::remove_dir_all(layer.store.dir()) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::DirectoryNotEmpty && tries < 100 => {
                tries += 1;
                layer.store.fetches_ended();
            }
            Err(source) => {
                return Err(EngineError::Io {
                    what: format!("removing layer {} from this worker's disk", layer.name),
                    source,
                });
            }
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}
