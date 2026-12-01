use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

use super::EngineError;
use super::cluster::{AnyLayer, LayerName, Told};
use super::extents::{ExtentMap, Piece, Place};
use super::format::{
    BLOCK, BLOCK_U64, Descriptor, Entry, EntryKind, MAX_ENTRIES, Pushed, SegmentKind, data_crc,
    encode_map, tag,
};
use super::place::{PoolPlace, Stream, flush_all};
use super::shared::Shared;
use super::store::{LayerStore, StoreError};

const MAX_PAYLOAD: u64 = 4 << 20;
const PUSH_ROUND: u64 = 64 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Live,
    Sealing,
    Sealed,
    Whole,
}

#[derive(Debug)]
pub struct Log {
    pub end: u64,
    pub seq: u64,
    pub phase: Phase,
    pub ends: BTreeMap<u32, u64>,
    pub dirty: BTreeSet<u32>,
    pub pushed: u64,
    pub failure: Option<String>,
    pub dropped: bool,
}

pub struct Layer {
    pub name: LayerName,
    pub tag: u64,
    pub store: Arc<LayerStore>,
    map: RwLock<ExtentMap>,
    log: Mutex<Log>,
    changed: Condvar,
    map_places: Mutex<BTreeMap<u32, PoolPlace>>,
}

#[derive(Clone, Copy)]
pub enum Write<'a> {
    Data { sector: u64, data: &'a [u8] },
    Zero { sector: u64, sectors: u64 },
}

struct Batcher<'a> {
    batches: Vec<Vec<Write<'a>>>,
    payload: u64,
    max_payload: u64,
}

impl<'a> Batcher<'a> {
    fn push(&mut self, write: Write<'a>, bytes: u64) {
        let full = self.batches.last().is_some_and(|batch| {
            batch.len() >= MAX_ENTRIES || self.payload + bytes > self.max_payload
        });
        if full {
            self.batches.push(Vec::new());
            self.payload = 0;
        }
        self.payload += bytes;
        if let Some(batch) = self.batches.last_mut() {
            batch.push(write);
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AppendError {
    #[error("the layer is frozen")]
    Sealed,
    #[error(transparent)]
    Store(#[from] StoreError),
}

pub struct Replayed {
    pub map: ExtentMap,
    pub end: u64,
    pub seq: u64,
    pub ends: BTreeMap<u32, u64>,
}

impl Layer {
    pub fn new(name: LayerName, store: Arc<LayerStore>, map: ExtentMap, log: Log) -> Arc<Self> {
        Arc::new(Self {
            tag: tag(name.as_str()),
            name,
            store,
            map: RwLock::new(map),
            log: Mutex::new(log),
            changed: Condvar::new(),
            map_places: Mutex::new(BTreeMap::new()),
        })
    }

    pub fn set_map_places(&self, places: BTreeMap<u32, PoolPlace>) {
        if let Ok(mut held) = self.map_places.lock() {
            *held = places;
        }
    }

    fn log(&self) -> MutexGuard<'_, Log> {
        self.log
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn phase(&self) -> Phase {
        self.log().phase
    }

    pub fn pieces(&self, sector: u64, sectors: u64, out: &mut Vec<Piece>) {
        match self.map.read() {
            Ok(map) => map.pieces(sector, sectors, out),
            Err(poisoned) => poisoned.into_inner().pieces(sector, sectors, out),
        }
    }

    pub fn extents(&self) -> usize {
        self.map.read().map(|map| map.len()).unwrap_or(0)
    }

    pub fn append(&self, writes: &[Write<'_>]) -> Result<(), AppendError> {
        let mut log = self.log();
        if log.phase != Phase::Live {
            return Err(AppendError::Sealed);
        }
        let segment = self.store.segment_size();
        let max_payload = MAX_PAYLOAD.min(segment - 2 * BLOCK_U64);
        let mut batcher = Batcher {
            batches: vec![Vec::new()],
            payload: 0,
            max_payload,
        };
        for write in writes {
            match *write {
                Write::Data { sector, data } => {
                    let step = (max_payload / 512 * 512) as usize;
                    for (index, part) in data.chunks(step).enumerate() {
                        let sector = sector + (index * step / 512) as u64;
                        batcher.push(Write::Data { sector, data: part }, part.len() as u64);
                    }
                }
                Write::Zero { sector, sectors } => {
                    let mut done = 0;
                    while done < sectors {
                        let step = (sectors - done).min(u64::from(u32::MAX) / 8 * 8);
                        let zero = Write::Zero {
                            sector: sector + done,
                            sectors: step,
                        };
                        batcher.push(zero, 0);
                        done += step;
                    }
                }
            }
        }
        let batches = batcher.batches;
        for batch in batches.iter().filter(|batch| !batch.is_empty()) {
            self.append_batch(&mut log, batch)?;
        }
        drop(log);
        self.changed.notify_all();
        Ok(())
    }

    fn append_batch(&self, log: &mut Log, writes: &[Write<'_>]) -> Result<(), AppendError> {
        let mut entries = Vec::with_capacity(writes.len());
        let mut data_len = 0usize;
        for write in writes {
            match *write {
                Write::Data { sector, data } => {
                    entries.push(Entry {
                        sector,
                        sectors: (data.len() / 512) as u32,
                        kind: EntryKind::Data {
                            crc: data_crc(data),
                        },
                    });
                    data_len += data.len();
                }
                Write::Zero { sector, sectors } => entries.push(Entry {
                    sector,
                    sectors: sectors as u32,
                    kind: EntryKind::Zero,
                }),
            }
        }
        let payload_blocks = data_len.div_ceil(BLOCK);
        let descriptor = Descriptor {
            tag: self.tag,
            seq: log.seq,
            payload_blocks: payload_blocks as u32,
            entries,
        };
        let mut batch = descriptor.encode().map_err(|error| StoreError::Io {
            what: format!("encoding a batch of layer {}", self.name),
            source: std::io::Error::other(error),
        })?;
        batch.reserve(payload_blocks * BLOCK);
        for write in writes {
            if let Write::Data { data, .. } = write {
                batch.extend_from_slice(data);
            }
        }
        batch.resize((1 + payload_blocks) * BLOCK, 0);
        let segment = self.store.segment_size();
        let bytes = batch.len() as u64;
        if log.end % segment + bytes > segment {
            let ordinal = self.store.ordinal(log.end);
            log.ends.insert(ordinal, log.end);
            log.end = (u64::from(ordinal) + 1) * segment + BLOCK_U64;
        }
        let at = log.end;
        self.store.write_local(at, &batch)?;
        {
            let mut map = self
                .map
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut offset = at + BLOCK_U64;
            for write in writes {
                match *write {
                    Write::Data { sector, data } => {
                        map.set(sector, (data.len() / 512) as u64, Place::Data(offset));
                        offset += data.len() as u64;
                    }
                    Write::Zero { sector, sectors } => map.set(sector, sectors, Place::Zero),
                }
            }
        }
        log.dirty.insert(self.store.ordinal(at));
        log.end = at + bytes;
        log.seq += 1;
        if log.end.is_multiple_of(segment) {
            log.ends.insert(self.store.ordinal(at), log.end);
            log.end += BLOCK_U64;
        }
        Ok(())
    }

    pub fn sync(&self) -> Result<(), StoreError> {
        let dirty = std::mem::take(&mut self.log().dirty);
        for ordinal in &dirty {
            if let Err(error) = self.store.sync(*ordinal) {
                self.log().dirty.extend(dirty.iter().copied());
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn seal(&self) -> u64 {
        let mut log = self.log();
        if log.phase == Phase::Live {
            log.phase = Phase::Sealing;
        }
        log.end
    }

    pub fn sealed(&self) {
        let mut log = self.log();
        if matches!(log.phase, Phase::Live | Phase::Sealing) {
            log.phase = Phase::Sealed;
        }
        drop(log);
        self.changed.notify_all();
    }

    pub fn wake(&self) {
        self.changed.notify_all();
    }

    pub fn dropped(&self) {
        self.log().dropped = true;
        self.changed.notify_all();
    }

    pub fn settled(&self, until: Instant) -> bool {
        let mut log = self.log();
        loop {
            let done = match log.phase {
                Phase::Live => log.pushed >= log.end,
                Phase::Sealing | Phase::Sealed => false,
                Phase::Whole => true,
            };
            if done {
                return true;
            }
            let now = Instant::now();
            if now >= until {
                return false;
            }
            log = match self.changed.wait_timeout(log, until - now) {
                Ok((log, _)) => log,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
    }

    pub fn unpushed(&self) -> u64 {
        let log = self.log();
        log.end.saturating_sub(log.pushed)
    }

    pub fn written(&self) -> bool {
        self.log().end > BLOCK_U64
    }

    pub fn in_the_pool(&self) -> bool {
        let log = self.log();
        match log.phase {
            Phase::Live => log.pushed >= log.end,
            Phase::Sealing | Phase::Sealed => false,
            Phase::Whole => true,
        }
    }

    pub fn failure(&self) -> Option<String> {
        self.log().failure.clone()
    }
}

pub fn replay(store: &Arc<LayerStore>, layer_tag: u64) -> Result<Replayed, StoreError> {
    let segment = store.segment_size();
    let mut map = ExtentMap::default();
    let mut ends = BTreeMap::new();
    let mut at = BLOCK_U64;
    let mut seq = 0;
    let mut turned = false;
    let mut block = vec![0; BLOCK];
    loop {
        let ordinal = store.ordinal(at);
        let batch = if store.has_ordinal(ordinal) {
            store.read(at, &mut block)?;
            match Descriptor::decode(&block) {
                Ok(descriptor)
                    if descriptor.tag == layer_tag
                        && descriptor.seq == seq
                        && at % segment + descriptor.bytes() <= segment =>
                {
                    let mut payload = vec![0; descriptor.payload_blocks as usize * BLOCK];
                    store.read(at + BLOCK_U64, &mut payload)?;
                    let mut offset = 0usize;
                    let sound = descriptor.entries.iter().all(|entry| match entry.kind {
                        EntryKind::Data { crc } => {
                            let len = entry.sectors as usize * 512;
                            let fits = offset + len <= payload.len();
                            let good = fits && data_crc(&payload[offset..offset + len]) == crc;
                            offset += len;
                            good
                        }
                        EntryKind::Zero => true,
                    });
                    sound.then_some(descriptor)
                }
                _ => None,
            }
        } else {
            None
        };
        match batch {
            Some(descriptor) => {
                let mut offset = at + BLOCK_U64;
                for entry in &descriptor.entries {
                    let sectors = u64::from(entry.sectors);
                    match entry.kind {
                        EntryKind::Data { .. } => {
                            map.set(entry.sector, sectors, Place::Data(offset));
                            offset += sectors * 512;
                        }
                        EntryKind::Zero => map.set(entry.sector, sectors, Place::Zero),
                    }
                }
                at += descriptor.bytes();
                seq += 1;
                turned = false;
                if at.is_multiple_of(segment) {
                    ends.insert(store.ordinal(at - 1), at);
                    at += BLOCK_U64;
                }
            }
            None if turned => {
                let ordinal = store.ordinal(at) - 1;
                at = ends.remove(&ordinal).unwrap_or(at);
                break;
            }
            None => {
                let ordinal = store.ordinal(at);
                ends.insert(ordinal, at);
                at = (u64::from(ordinal) + 1) * segment + BLOCK_U64;
                turned = true;
            }
        }
    }
    Ok(Replayed {
        map,
        end: at,
        seq,
        ends,
    })
}

pub fn push(shared: &Arc<Shared>, layer: &Arc<Layer>) {
    let segment = shared.segment;
    let mut wait = Duration::from_millis(50);
    loop {
        let range = {
            let mut log = layer.log();
            loop {
                if shared.is_stopped() {
                    return;
                }
                if log.pushed.is_multiple_of(segment) {
                    log.pushed += BLOCK_U64;
                    continue;
                }
                let ordinal = layer.store.ordinal(log.pushed);
                if let Some(&ordinal_end) = log.ends.get(&ordinal)
                    && log.pushed >= ordinal_end
                    && log.end > ordinal_end
                {
                    log.pushed = (u64::from(ordinal) + 1) * segment + BLOCK_U64;
                    continue;
                }
                if log.pushed < log.end {
                    let until = log.ends.get(&ordinal).copied().unwrap_or(log.end);
                    break Some((log.pushed, until.min(log.pushed + PUSH_ROUND)));
                }
                if log.phase == Phase::Sealed {
                    break None;
                }
                if log.dropped {
                    return;
                }
                log = match layer.changed.wait_timeout(log, Duration::from_secs(1)) {
                    Ok((log, _)) => log,
                    Err(poisoned) => poisoned.into_inner().0,
                };
            }
        };
        let done = match range {
            Some((from, to)) => push_range(shared, layer, from, to).map(|()| Some(to)),
            None => finish(shared, layer).map(|()| None),
        };
        match done {
            Ok(Some(to)) => {
                wait = Duration::from_millis(50);
                let marker = Pushed {
                    tag: layer.tag,
                    through: to,
                };
                let path = layer.store.dir().join("pushed");
                let temporary = layer.store.dir().join("pushed.new");
                if let Err(error) = fs::write(&temporary, marker.encode())
                    .and_then(|()| fs::rename(&temporary, &path))
                {
                    tracing::warn!(layer = %layer.name, %error, "the push marker was not written");
                }
                shared.tell(Told::Pushed {
                    layer: layer.name.clone(),
                    through: to,
                });
                {
                    let mut log = layer.log();
                    log.pushed = to;
                    log.failure = None;
                }
                layer.changed.notify_all();
            }
            Ok(None) => return,
            Err(EngineError::Stopped) => return,
            Err(error) => {
                tracing::warn!(layer = %layer.name, %error, "pushing a layer failed; trying again");
                layer.log().failure = Some(error.to_string());
                if shared.pause(wait) {
                    return;
                }
                wait = (wait * 2).min(Duration::from_secs(5));
            }
        }
    }
}

fn push_range(
    shared: &Arc<Shared>,
    layer: &Arc<Layer>,
    from: u64,
    to: u64,
) -> Result<(), EngineError> {
    let mark = shared.pools.mark();
    let ordinal = layer.store.ordinal(from);
    let place = match layer.store.place(ordinal) {
        Some(place) => place,
        None => {
            let any = AnyLayer::Disk(layer.name.clone());
            let segment = shared.segment_waiting(&any)?;
            let place = shared
                .pools
                .take(segment, SegmentKind::Log, ordinal, &any)?;
            layer.store.set_place(ordinal, place.clone());
            place
        }
    };
    let mut data = vec![0; (to - from) as usize];
    layer
        .store
        .read_local(from, &mut data)
        .map_err(|error| EngineError::Invalid(error.to_string()))?;
    let (sender, receiver) = std::sync::mpsc::channel();
    let pieces = data.chunks(super::format::PIECE as usize).count();
    let base = place.at + from % shared.segment;
    for (index, piece) in data.chunks(super::format::PIECE as usize).enumerate() {
        let sender = sender.clone();
        place.pool.write_then(
            base + (index as u64) * super::format::PIECE,
            Arc::from(piece),
            Box::new(move |written| {
                let _ = sender.send(written);
            }),
        );
    }
    drop(sender);
    for _ in 0..pieces {
        receiver
            .recv()
            .map_err(|_| EngineError::Invalid("a write to the pool was dropped".to_owned()))??;
    }
    flush_all(&[&place], mark)?;
    Ok(())
}

fn finish(shared: &Arc<Shared>, layer: &Arc<Layer>) -> Result<(), EngineError> {
    let mark = shared.pools.mark();
    let (end, seq) = {
        let log = layer.log();
        (log.end, log.seq)
    };
    let extents = layer
        .map
        .read()
        .map(|map| map.extents())
        .unwrap_or_default();
    let stream = encode_map(layer.tag, end, seq, &extents);
    let layout = Stream {
        segment: shared.segment,
    };
    let any = AnyLayer::Disk(layer.name.clone());
    let mut places = layer
        .map_places
        .lock()
        .map(|places| places.clone())
        .unwrap_or_default();
    for ordinal in 0..layout.segments_for(stream.len() as u64) {
        if let std::collections::btree_map::Entry::Vacant(vacant) = places.entry(ordinal) {
            let segment = shared.segment_waiting(&any)?;
            vacant.insert(
                shared
                    .pools
                    .take(segment, SegmentKind::Map, ordinal, &any)?,
            );
            layer.set_map_places(places.clone());
        }
    }
    layout.write(&places, 0, &stream)?;
    let all: Vec<&PoolPlace> = places.values().collect();
    flush_all(&all, mark)?;
    tracing::info!(layer = %layer.name, extents = extents.len(), end, "a frozen layer is whole in the pool");
    shared.tell(Told::Whole(any));
    layer.log().phase = Phase::Whole;
    layer.changed.notify_all();
    Ok(())
}
