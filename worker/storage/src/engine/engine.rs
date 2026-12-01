use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::cluster::{AnyLayer, Asking, LayerName, Segment, Told, VolumeName};
use super::disk::{Chain, Disk};
use super::extents::ExtentMap;
use super::format::{BLOCK, BLOCK_U64, MapHeader, Pushed, decode_extents, tag};
use super::layer::{Layer, Log, Phase, push, replay};
use super::place::{Found, Stream};
use super::shared::Shared;
use super::store::{LayerStore, Opening, StoreError};
use super::{EngineConfig, EngineError};

type Slot = Arc<Mutex<Option<Arc<Disk>>>>;

const CHUNKS_EVERY: Duration = Duration::from_secs(10);

pub struct Engine {
    pub(super) shared: Arc<Shared>,
    volumes: Arc<Mutex<HashMap<VolumeName, Slot>>>,
    layers: Mutex<HashMap<LayerName, Arc<Layer>>>,
    pushing: Mutex<Vec<Arc<Layer>>>,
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
    pub fn new(config: EngineConfig) -> Result<Arc<Engine>, EngineError> {
        let EngineConfig {
            node,
            local,
            pools,
            chunk,
            segment,
            cluster,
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
        let writer = super::store::chunk_writer();
        let volumes: Arc<Mutex<HashMap<VolumeName, Slot>>> = Arc::default();
        let engine = Arc::new(Engine {
            shared: Arc::new(Shared::new(
                layers_root,
                memory_root,
                pools,
                cluster,
                chunk,
                writer,
            )),
            volumes: Arc::clone(&volumes),
            layers: Mutex::new(HashMap::new()),
            pushing: Mutex::new(Vec::new()),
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
        Ok(engine)
    }

    fn slot(&self, volume: &VolumeName) -> Result<Slot, EngineError> {
        let mut volumes = self.volumes.lock().map_err(|_| EngineError::Stopped)?;
        Ok(Arc::clone(volumes.entry(volume.clone()).or_default()))
    }

    pub fn disk(&self, volume: &VolumeName) -> Option<Arc<Disk>> {
        let slot = self.volumes.lock().ok()?.get(volume).cloned()?;
        slot.lock().ok()?.clone()
    }

    pub fn warm(&self, volume: &VolumeName) -> Result<Arc<Disk>, EngineError> {
        if self.shared.is_stopped() {
            return Err(EngineError::Stopped);
        }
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
        let mut frozen = Vec::with_capacity(record.chain.frozen.len());
        for name in &record.chain.frozen {
            frozen.push(self.frozen_layer(name, &segments)?);
        }
        let live = match &record.chain.live {
            Some(name) => Some(self.live_layer(name, &segments)?),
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
        Ok(disk)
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
        if let Ok(mut pushing) = self.pushing.lock() {
            pushing.retain(|held| held.phase() != Phase::Whole);
            pushing.push(Arc::clone(layer));
        }
        let shared = Arc::clone(&self.shared);
        let pushed = Arc::clone(layer);
        self.shared
            .spawn(format!("virtax-push-{}", layer.name), move || {
                push(&shared, &pushed)
            });
    }

    fn holds_all(&self, found: &Found) -> bool {
        found.held_elsewhere == 0 && found.sealed == 0
    }

    fn frozen_layer(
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
            return Ok(layer);
        }
        let any = AnyLayer::Disk(name.clone());
        let found = self.shared.pools.find(&any, segments)?;
        let end = found
            .log
            .keys()
            .next_back()
            .map_or(0, |last| (u64::from(*last) + 1) * self.shared.segment);
        if !found.map.is_empty()
            && let Some(layer) = self.whole_layer(name, &found, end)?
        {
            self.remember(&layer);
            return Ok(layer);
        }
        let mine = self.holds_all(&found);
        if mine && LayerStore::exists(&self.shared.layers_root, name.as_str()) {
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
        let replayed = replay(&store, layer_tag)?;
        let pooled = match store.local_from() {
            0 => BLOCK_U64,
            from => from + BLOCK_U64,
        };
        let pushed = fs::read(store.dir().join("pushed"))
            .ok()
            .and_then(|record| Pushed::decode(&record).ok())
            .filter(|marker| marker.tag == layer_tag)
            .map_or(pooled, |marker| marker.through.max(pooled))
            .min(replayed.end);
        tracing::info!(layer = %name, end = replayed.end, batches = replayed.seq, pushed, "a layer's log was read back from this worker's disk");
        let log = Log {
            end: replayed.end,
            seq: replayed.seq,
            phase,
            ends: replayed.ends,
            dirty: BTreeSet::new(),
            pushed,
            failure: None,
            dropped: false,
        };
        let layer = Layer::new(name.clone(), store, replayed.map, log);
        layer.set_map_places(found.map.clone());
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
        let replayed = replay(&store, tag(name.as_str()))?;
        tracing::info!(layer = %name, end = replayed.end, batches = replayed.seq, "a layer's log was read back from the pool");
        let mut ends = replayed.ends;
        let (log_end, pushed) = match phase {
            Phase::Live if end > 0 => {
                let last = u32::try_from(end / self.shared.segment - 1).unwrap_or(u32::MAX);
                ends.insert(last, replayed.end);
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
        };
        let layer = Layer::new(name.clone(), store, replayed.map, log);
        layer.set_map_places(found.map.clone());
        Ok(layer)
    }

    fn live_layer(
        &self,
        name: &LayerName,
        segments: &[Segment],
    ) -> Result<Arc<Layer>, EngineError> {
        if let Some(layer) = self.known(name) {
            return Ok(layer);
        }
        let any = AnyLayer::Disk(name.clone());
        let found = self.shared.pools.find(&any, segments)?;
        let end = found
            .log
            .keys()
            .next_back()
            .map_or(0, |last| (u64::from(*last) + 1) * self.shared.segment);
        let local = LayerStore::exists(&self.shared.layers_root, name.as_str());
        let layer = if local && self.holds_all(&found) {
            self.recovered(name, &found, Phase::Live)?
        } else if !found.log.is_empty() {
            self.replayed(name, &found, end, Phase::Live)?
        } else {
            self.fresh(name)?
        };
        self.remember(&layer);
        self.start_pushing(&layer);
        Ok(layer)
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
        };
        Ok(Layer::new(name.clone(), store, ExtentMap::default(), log))
    }

    pub fn freeze(&self, volume: &VolumeName, live: LayerName) -> Result<(), EngineError> {
        let disk = self
            .disk(volume)
            .ok_or_else(|| EngineError::NotWarm(volume.clone()))?;
        let chain = disk.chain();
        let Some(old) = chain.live.clone() else {
            return Err(EngineError::NoLiveLayer(volume.clone()));
        };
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

    pub fn drop_volume(&self, volume: &VolumeName) -> Result<(), EngineError> {
        if self.disk(volume).is_none() {
            let record = match self.shared.cluster.volume(volume) {
                Ok((record, _)) => record,
                Err(Asking::No(_)) => {
                    self.shared.tell(Told::Dropped(volume.clone()));
                    return Ok(());
                }
                Err(Asking::Unanswered(why)) => return Err(EngineError::Unanswered(why)),
            };
            let left_here = record
                .chain
                .frozen
                .iter()
                .chain(&record.chain.live)
                .any(|layer| LayerStore::exists(&self.shared.layers_root, layer.as_str()));
            if !left_here {
                self.shared.tell(Told::Dropped(volume.clone()));
                return Ok(());
            }
            self.warm(volume)?;
        }
        let slot = self
            .volumes
            .lock()
            .map_err(|_| EngineError::Stopped)?
            .remove(volume);
        let disk = slot.and_then(|slot| slot.lock().ok()?.take());
        if let Some(disk) = disk {
            disk.log_chunks();
            let others = self.layers_in_use();
            let chain = disk.chain();
            for layer in chain.live.iter().chain(chain.frozen.iter().rev()) {
                if !others.contains(&layer.name) {
                    self.give_up(layer)?;
                }
            }
        }
        tracing::info!(%volume, "a volume is dropped from this worker");
        self.shared.tell(Told::Dropped(volume.clone()));
        Ok(())
    }

    fn layers_in_use(&self) -> BTreeSet<LayerName> {
        let slots: Vec<Slot> = self
            .volumes
            .lock()
            .map(|volumes| volumes.values().cloned().collect())
            .unwrap_or_default();
        slots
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
            .collect()
    }

    fn give_up(&self, layer: &Arc<Layer>) -> Result<(), EngineError> {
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
        layer.dropped();
        if let Ok(mut layers) = self.layers.lock() {
            layers.remove(&layer.name);
        }
        if let Ok(mut pushing) = self.pushing.lock() {
            pushing.retain(|held| !Arc::ptr_eq(held, layer));
        }
        match fs::remove_dir_all(layer.store.dir()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(EngineError::Io {
                what: format!("removing layer {} from this worker's disk", layer.name),
                source,
            }),
        }?;
        tracing::info!(layer = %layer.name, took = ?started.elapsed(), "a layer is in the pool and given up here");
        Ok(())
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

    pub fn settle(&self, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        let pushing = self
            .pushing
            .lock()
            .map(|pushing| pushing.clone())
            .unwrap_or_default();
        pushing.iter().all(|layer| layer.settled(until))
    }

    pub fn stop(&self) {
        self.shared.halt();
        if let Ok(pushing) = self.pushing.lock() {
            for layer in pushing.iter() {
                layer.wake();
            }
        }
        self.shared.join();
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}
