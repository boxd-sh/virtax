use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use super::cluster::{LayerName, VolumeName};
use super::extents::{Piece, Place};
use super::layer::{AppendError, Layer, Write};
use super::store::{Came, StoreError};
use super::{DiskError, SECTOR};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunks {
    pub layer: LayerName,
    pub fetched: u64,
    pub found: u64,
    pub pool_bytes: u64,
}

pub struct Chain {
    pub live: Option<Arc<Layer>>,
    pub frozen: Vec<Arc<Layer>>,
    counts: HashMap<LayerName, Arc<Counts>>,
}

struct Counts {
    touched: Box<[AtomicU64]>,
    fetched: AtomicU64,
    found: AtomicU64,
    pool_bytes: AtomicU64,
    waits: Mutex<Vec<Duration>>,
    logged: AtomicU64,
}

impl Counts {
    fn new(layer: &Layer) -> Self {
        Self {
            touched: (0..layer.store.pooled_chunks().div_ceil(64))
                .map(|_| AtomicU64::new(0))
                .collect(),
            fetched: AtomicU64::new(0),
            found: AtomicU64::new(0),
            pool_bytes: AtomicU64::new(0),
            waits: Mutex::new(Vec::new()),
            logged: AtomicU64::new(0),
        }
    }

    fn first_touch(&self, chunk: u64) -> bool {
        let bit = 1u64 << (chunk % 64);
        self.touched
            .get((chunk / 64) as usize)
            .is_some_and(|word| word.fetch_or(bit, Ordering::Relaxed) & bit == 0)
    }

    fn came(&self, chunk: u64, came: Came, chunk_size: u64) {
        match came {
            Came::Fetched(wait) => {
                self.first_touch(chunk);
                self.fetched.fetch_add(1, Ordering::Relaxed);
                self.pool_bytes.fetch_add(chunk_size, Ordering::Relaxed);
                self.waits
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(wait);
            }
            Came::Here | Came::Joined => {
                if self.first_touch(chunk) {
                    self.found.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    fn line(&self, volume: &VolumeName, layer: &LayerName) -> String {
        let fetched = self.fetched.load(Ordering::Relaxed);
        let found = self.found.load(Ordering::Relaxed);
        let mut waits = self
            .waits
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        waits.sort();
        let mut line = format!(
            "chunks volume={volume} layer={layer} fetched={fetched} found={found} pool_bytes={} first_read_ms=",
            self.pool_bytes.load(Ordering::Relaxed)
        );
        match (waits.first(), waits.get(waits.len() / 2), waits.last()) {
            (Some(min), Some(median), Some(max)) => {
                let ms = |wait: &Duration| wait.as_secs_f64() * 1000.0;
                let _ = write!(line, "{:.2}/{:.2}/{:.2}", ms(min), ms(median), ms(max));
            }
            _ => line.push('-'),
        }
        line
    }
}

impl Chain {
    pub fn new(live: Option<Arc<Layer>>, frozen: Vec<Arc<Layer>>) -> Self {
        Self {
            live,
            frozen,
            counts: HashMap::new(),
        }
    }

    fn counted(mut self, previous: Option<&Chain>) -> Self {
        let layers: Vec<Arc<Layer>> = self.top_down().cloned().collect();
        for layer in layers {
            let counts = previous
                .and_then(|chain| chain.counts.get(&layer.name).cloned())
                .unwrap_or_else(|| Arc::new(Counts::new(&layer)));
            self.counts.insert(layer.name.clone(), counts);
        }
        self
    }

    fn top_down(&self) -> impl Iterator<Item = &Arc<Layer>> {
        self.live.iter().chain(self.frozen.iter().rev())
    }
}

pub struct Disk {
    volume: VolumeName,
    size: AtomicU64,
    chain: RwLock<Arc<Chain>>,
}

impl From<StoreError> for DiskError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Pool(failure) => DiskError::Pool(failure),
            StoreError::Io { what, source } => DiskError::Io { what, source },
            other => DiskError::Corrupt(other.to_string()),
        }
    }
}

enum Step {
    Read {
        layer: Arc<Layer>,
        counts: Option<Arc<Counts>>,
        offset: usize,
        len: usize,
        place: u64,
    },
    Zero {
        offset: usize,
        len: usize,
    },
}

impl Disk {
    pub(super) fn new(volume: VolumeName, size: u64, chain: Chain) -> Self {
        Self {
            volume,
            size: AtomicU64::new(size),
            chain: RwLock::new(Arc::new(chain.counted(None))),
        }
    }

    pub fn volume(&self) -> &VolumeName {
        &self.volume
    }

    pub fn size(&self) -> u64 {
        self.size.load(Ordering::Acquire)
    }

    pub(super) fn grow(&self, to: u64) -> Result<u64, u64> {
        let from = self.size.fetch_max(to, Ordering::AcqRel);
        match to < from {
            true => Err(from),
            false => Ok(from),
        }
    }

    pub(super) fn chain(&self) -> Arc<Chain> {
        match self.chain.read() {
            Ok(chain) => Arc::clone(&chain),
            Err(poisoned) => Arc::clone(&poisoned.into_inner()),
        }
    }

    pub(super) fn replace(&self, chain: Chain) {
        let chain = Arc::new(chain.counted(Some(&self.chain())));
        match self.chain.write() {
            Ok(mut held) => *held = chain,
            Err(poisoned) => *poisoned.into_inner() = chain,
        }
    }

    fn check(&self, at: u64, len: u64) -> Result<(), DiskError> {
        if !at.is_multiple_of(SECTOR) || !len.is_multiple_of(SECTOR) {
            return Err(DiskError::Unaligned { at, len });
        }
        let size = self.size();
        match at.checked_add(len) {
            Some(end) if end <= size => Ok(()),
            _ => Err(DiskError::OutOfRange { at, len, size }),
        }
    }

    pub fn read(&self, at: u64, into: &mut [u8]) -> Result<(), DiskError> {
        self.check(at, into.len() as u64)?;
        if into.is_empty() {
            return Ok(());
        }
        let chain = self.chain();
        let first = at / SECTOR;
        let mut holes = vec![(first, into.len() as u64 / SECTOR)];
        let mut steps = Vec::new();
        let mut pieces = Vec::new();
        for layer in chain.top_down() {
            if holes.is_empty() {
                break;
            }
            let mut left = Vec::new();
            for (sector, sectors) in holes.drain(..) {
                pieces.clear();
                layer.pieces(sector, sectors, &mut pieces);
                for piece in &pieces {
                    match *piece {
                        Piece::Found {
                            sector,
                            sectors,
                            place,
                        } => {
                            let offset = ((sector - first) * SECTOR) as usize;
                            let len = (sectors * SECTOR) as usize;
                            steps.push(match place {
                                Place::Data(place) => Step::Read {
                                    layer: Arc::clone(layer),
                                    counts: chain.counts.get(&layer.name).cloned(),
                                    offset,
                                    len,
                                    place,
                                },
                                Place::Zero => Step::Zero { offset, len },
                            });
                        }
                        Piece::Hole { sector, sectors } => left.push((sector, sectors)),
                    }
                }
            }
            holes = left;
        }
        for (sector, sectors) in holes {
            steps.push(Step::Zero {
                offset: ((sector - first) * SECTOR) as usize,
                len: (sectors * SECTOR) as usize,
            });
        }
        for step in steps {
            match step {
                Step::Read {
                    layer,
                    counts,
                    offset,
                    len,
                    place,
                } => match counts {
                    Some(counts) => {
                        let size = layer.store.chunk_size();
                        layer.store.read_counted(
                            place,
                            &mut into[offset..offset + len],
                            &mut |chunk, came| counts.came(chunk, came, size),
                        )?
                    }
                    None => layer.store.read(place, &mut into[offset..offset + len])?,
                },
                Step::Zero { offset, len } => into[offset..offset + len].fill(0),
            }
        }
        Ok(())
    }

    fn append(&self, write: Write<'_>) -> Result<(), DiskError> {
        loop {
            let chain = self.chain();
            let Some(live) = &chain.live else {
                return Err(DiskError::ReadOnly(self.volume.clone()));
            };
            match live.append(&[write]) {
                Ok(()) => return Ok(()),
                Err(AppendError::Sealed) => std::thread::yield_now(),
                Err(AppendError::Store(error)) => return Err(error.into()),
            }
        }
    }

    pub fn write(&self, at: u64, data: &[u8]) -> Result<(), DiskError> {
        self.check(at, data.len() as u64)?;
        if data.is_empty() {
            return Ok(());
        }
        self.append(Write::Data {
            sector: at / SECTOR,
            data,
        })
    }

    pub fn write_zeroes(&self, at: u64, len: u64) -> Result<(), DiskError> {
        self.check(at, len)?;
        if len == 0 {
            return Ok(());
        }
        self.append(Write::Zero {
            sector: at / SECTOR,
            sectors: len / SECTOR,
        })
    }

    pub fn discard(&self, at: u64, len: u64) -> Result<(), DiskError> {
        self.write_zeroes(at, len)
    }

    pub fn unpushed(&self) -> u64 {
        self.chain().live.as_ref().map_or(0, |live| live.unpushed())
    }

    pub fn flush(&self) -> Result<(), DiskError> {
        Ok(())
    }

    pub fn chunks(&self) -> Vec<Chunks> {
        let chain = self.chain();
        chain
            .top_down()
            .filter_map(|layer| {
                let counts = chain.counts.get(&layer.name)?;
                Some(Chunks {
                    layer: layer.name.clone(),
                    fetched: counts.fetched.load(Ordering::Relaxed),
                    found: counts.found.load(Ordering::Relaxed),
                    pool_bytes: counts.pool_bytes.load(Ordering::Relaxed),
                })
            })
            .collect()
    }

    pub fn log_chunks(&self) {
        self.chunk_lines(false);
    }

    pub(super) fn chunk_lines(&self, changed_only: bool) {
        let chain = self.chain();
        for layer in chain.top_down() {
            let Some(counts) = chain.counts.get(&layer.name) else {
                continue;
            };
            let seen =
                counts.fetched.load(Ordering::Relaxed) + counts.found.load(Ordering::Relaxed);
            if seen == 0 || (changed_only && counts.logged.swap(seen, Ordering::Relaxed) == seen) {
                continue;
            }
            counts.logged.store(seen, Ordering::Relaxed);
            tracing::info!("{}", counts.line(&self.volume, &layer.name));
        }
    }

    pub fn layers(&self) -> Vec<String> {
        let chain = self.chain();
        chain
            .frozen
            .iter()
            .chain(chain.live.iter())
            .map(|layer| layer.name.to_string())
            .collect()
    }
}
