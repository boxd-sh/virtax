use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, RwLock, mpsc};
use std::time::{Duration, Instant};

use super::format::{HAVE_BYTES, LayerState, PIECE, decode_have, encode_have};

const GRAIN: u64 = 64 << 10;
const DROPPING: &str = ".dropping";
use super::place::PoolPlace;
use super::pool::PoolFailure;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{what}: {source}")]
    Io {
        what: String,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Pool(#[from] PoolFailure),
    #[error("no segment holds the layer's bytes at {0}")]
    NoSegment(u64),
    #[error("the store of fetched chunks has stopped")]
    Stopped,
}

fn io(what: impl Into<String>) -> impl FnOnce(io::Error) -> StoreError {
    let what = what.into();
    move |source| StoreError::Io { what, source }
}

#[derive(Debug, Clone)]
enum PieceState {
    Waiting,
    Here,
    Failed(PoolFailure),
}

struct FetchState {
    data: Vec<u8>,
    pieces: Vec<PieceState>,
}

pub struct Fetch {
    chunk: u64,
    started: Instant,
    recorded: std::sync::atomic::AtomicBool,
    state: Mutex<FetchState>,
    arrived: Condvar,
}

pub struct Stored {
    store: Arc<LayerStore>,
    fetch: Arc<Fetch>,
}

/// Keeps each fetched chunk on the worker's disk, unless the disk is `tight`:
/// then the chunk is only handed to whoever waits for it, so that what a read
/// brings from the pool does not fill the disk again as room is being made.
/// A chunk kept is a copy of what the pool has: it is said on the writer's
/// `droppable`.
pub fn chunk_writer(tight: Arc<std::sync::atomic::AtomicBool>) -> ChunkWriter {
    let (sender, receiver) = mpsc::channel::<Stored>();
    let droppable = super::shared::Droppable::default();
    let said = Arc::clone(&droppable);
    std::thread::Builder::new()
        .name("virtax-chunks".to_owned())
        .spawn(move || {
            for stored in receiver {
                if tight.load(Ordering::Acquire) {
                    stored.store.fetch_ended(stored.fetch.chunk);
                } else if stored.store.keep(&stored.fetch) {
                    super::shared::said_droppable(&said);
                }
            }
        })
        .map_err(|error| tracing::error!(%error, "the chunk writer did not start"))
        .ok();
    ChunkWriter {
        chunks: sender,
        droppable,
    }
}

/// Where fetched chunks go to be kept, and the count each one kept is said on.
pub struct ChunkWriter {
    pub chunks: mpsc::Sender<Stored>,
    pub droppable: super::shared::Droppable,
}

pub struct LayerStore {
    name: String,
    dir: PathBuf,
    segment: u64,
    chunk: u64,
    local_from: AtomicU64,
    files: RwLock<HashMap<u32, Arc<File>>>,
    places: RwLock<BTreeMap<u32, PoolPlace>>,
    have: RwLock<Vec<AtomicU64>>,
    have_file: Mutex<Option<File>>,
    fetching: Mutex<HashMap<u64, Arc<Fetch>>>,
    fetched: Condvar,
    writer: Mutex<mpsc::Sender<Stored>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Came {
    Here,
    Fetched(Duration),
    Joined,
}

/// Whether a layer's local record is put on the disk before it is used, or
/// is only a cache's: a whole layer opened from the pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Record {
    Synced,
    Cache,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opening {
    Fresh { local_from: u64 },
    Pooled { end: u64 },
    Recover,
}

fn commands(chunk: u64, within: u64, len: u64) -> Vec<(u64, u64)> {
    let first_from = within / GRAIN * GRAIN;
    let wanted_to = (within + len.max(1)).min(chunk).div_ceil(GRAIN) * GRAIN;
    let first_to = wanted_to.min(first_from + PIECE).min(chunk);
    let mut commands = vec![(first_from, first_to)];
    let mut split = |from: u64, to: u64| {
        let mut at = from;
        while at < to {
            let next = (at + PIECE).min(to);
            commands.push((at, next));
            at = next;
        }
    };
    split(first_to, chunk);
    split(0, first_from);
    commands
}

pub fn escaped(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for byte in name.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' => out.push(char::from(byte)),
            other => out.push_str(&format!("%{other:02x}")),
        }
    }
    out
}

pub fn unescaped(file: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(file.len());
    let mut rest = file.as_bytes();
    while let [first, after @ ..] = rest {
        match (first, after) {
            (b'%', [high, low, after @ ..]) => {
                let hex = [*high, *low];
                bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
                rest = after;
            }
            (b'%', _) => return None,
            (byte, after) => {
                bytes.push(*byte);
                rest = after;
            }
        }
    }
    let name = String::from_utf8(bytes).ok()?;
    (!name.is_empty() && escaped(&name) == file).then_some(name)
}

impl LayerStore {
    pub fn open(
        root: &Path,
        name: &str,
        segment: u64,
        chunk: u64,
        opening: Opening,
        writer: mpsc::Sender<Stored>,
    ) -> Result<Option<Arc<Self>>, StoreError> {
        let dir = root.join(escaped(name));
        let found = fs::read(dir.join("layer"))
            .ok()
            .and_then(|record| LayerState::decode(&record).ok())
            .filter(|state| {
                state.layer == name && state.segment == segment && state.chunk == chunk
            });
        let (local_from, pooled_end, keep, record) = match (opening, &found) {
            (Opening::Fresh { local_from }, _) => (local_from, local_from, false, Record::Synced),
            (Opening::Pooled { end }, Some(state)) => (state.local_from, end, true, Record::Synced),
            (Opening::Pooled { end }, None) => (u64::MAX, end, false, Record::Cache),
            (Opening::Recover, Some(state)) => {
                (state.local_from, state.local_from, true, Record::Synced)
            }
            (Opening::Recover, None) => return Ok(None),
        };
        let cleared = !keep && dir.exists();
        if cleared {
            fs::remove_dir_all(&dir).map_err(io(format!("clearing {}", dir.display())))?;
        }
        fs::create_dir_all(&dir).map_err(io(format!("creating {}", dir.display())))?;
        if cleared && record == Record::Cache {
            fs::File::open(root)
                .and_then(|parent| parent.sync_all())
                .map_err(io(format!("syncing {}", root.display())))?;
            #[cfg(test)]
            tests::synced();
        }
        let state = LayerState {
            layer: name.to_owned(),
            segment,
            chunk,
            local_from,
        };
        let pooled_chunks = pooled_end.min(local_from).div_ceil(chunk);
        let have: Vec<AtomicU64> = (0..pooled_chunks.div_ceil(64))
            .map(|_| AtomicU64::new(0))
            .collect();
        let store = Arc::new(Self {
            name: name.to_owned(),
            dir,
            segment,
            chunk,
            local_from: AtomicU64::new(local_from),
            files: RwLock::new(HashMap::new()),
            places: RwLock::new(BTreeMap::new()),
            have: RwLock::new(have),
            have_file: Mutex::new(None),
            fetching: Mutex::new(HashMap::new()),
            fetched: Condvar::new(),
            writer: Mutex::new(writer),
        });
        if keep {
            store.load_have()?;
            store.remove_strays();
        }
        if !keep || found.as_ref() != Some(&state) {
            store.save_state(&state, record)?;
        }
        Ok(Some(store))
    }

    pub fn exists(root: &Path, name: &str) -> bool {
        root.join(escaped(name)).join("layer").exists()
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn local_from(&self) -> u64 {
        self.local_from.load(Ordering::Acquire)
    }

    /// Puts the layer's record in place whole: written aside and renamed over
    /// the record. A [`Record::Synced`] has the record and the directory
    /// synced, so that a power loss leaves the record before or the one after,
    /// never an empty one that names no layer. A [`Record::Cache`], a whole
    /// layer opened from the pool, keeps only copies of what the pool has: a
    /// record lost or torn decodes as none, and the next open clears the
    /// directory and reads from the pool again. A directory such an open
    /// cleared was synced away before the record is written.
    fn save_state(&self, state: &LayerState, record: Record) -> Result<(), StoreError> {
        let path = self.dir.join("layer");
        let temporary = self.dir.join("layer.new");
        let mut file =
            fs::File::create(&temporary).map_err(io(format!("writing {}", temporary.display())))?;
        std::io::Write::write_all(&mut file, &state.encode())
            .map_err(io(format!("writing {}", temporary.display())))?;
        if record == Record::Cache {
            debug_assert_eq!(
                state.local_from,
                u64::MAX,
                "only a whole layer's record is a cache"
            );
            #[cfg(test)]
            tests::cached();
            drop(file);
            return fs::rename(&temporary, &path)
                .map_err(io(format!("renaming {}", path.display())));
        }
        file.sync_all()
            .map_err(io(format!("syncing {}", temporary.display())))?;
        #[cfg(test)]
        tests::synced();
        drop(file);
        fs::rename(&temporary, &path).map_err(io(format!("renaming {}", path.display())))?;
        fs::File::open(&self.dir)
            .and_then(|directory| directory.sync_all())
            .map_err(io(format!("syncing {}", self.dir.display())))?;
        #[cfg(test)]
        tests::synced();
        Ok(())
    }

    fn load_have(&self) -> Result<(), StoreError> {
        let path = self.dir.join("have");
        let records = match fs::read(&path) {
            Ok(records) => records,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io(format!("reading {}", path.display()))(error)),
        };
        let chunks: Vec<u64> = records
            .as_chunks::<HAVE_BYTES>()
            .0
            .iter()
            .map_while(|record| decode_have(record))
            .collect();
        let local_from = self.local_from();
        let unsure =
            (local_from != 0 && local_from != u64::MAX).then(|| self.ordinal(local_from - 1));
        let (kept, gone): (Vec<u64>, Vec<u64>) = chunks.into_iter().partition(|chunk| {
            let ordinal = self.ordinal(chunk * self.chunk);
            Some(ordinal) != unsure && self.dir.join(ordinal.to_string()).exists()
        });
        for chunk in &kept {
            self.mark(*chunk);
        }
        if !gone.is_empty() {
            tracing::warn!(layer = self.name, chunks = ?gone, "chunks recorded kept on this worker's disk are not there, or lie in the last segment of the log before this copy began, which its writer may have written on since; they are read from the pool again");
            let temporary = self.dir.join("have.new");
            let records: Vec<u8> = kept.iter().flat_map(|chunk| encode_have(*chunk)).collect();
            fs::write(&temporary, records)
                .and_then(|()| fs::rename(&temporary, &path))
                .map_err(io(format!("writing {}", path.display())))?;
        }
        Ok(())
    }

    fn mark(&self, chunk: u64) {
        let have = self.have.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(word) = have.get((chunk / 64) as usize) {
            word.fetch_or(1 << (chunk % 64), Ordering::Release);
        }
    }

    fn has(&self, chunk: u64) -> bool {
        let have = self.have.read().unwrap_or_else(PoisonError::into_inner);
        have.get((chunk / 64) as usize)
            .is_some_and(|word| word.load(Ordering::Acquire) & (1 << (chunk % 64)) != 0)
    }

    fn has_any(&self, chunks: std::ops::Range<u64>) -> bool {
        chunks.into_iter().any(|chunk| self.has(chunk))
    }

    fn ordinal_files(&self) -> Vec<u32> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        entries
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
            .collect()
    }

    fn chunks_of(&self, ordinal: u32) -> std::ops::Range<u64> {
        let from = u64::from(ordinal) * self.segment;
        from / self.chunk..(from + self.segment).div_ceil(self.chunk)
    }

    fn below_local(&self, ordinal: u32) -> bool {
        (u64::from(ordinal) + 1).saturating_mul(self.segment) <= self.local_from()
    }

    /// Removes the files of segments that lie wholly below `local_from` and
    /// keep no fetched chunk, and the files a drop set aside: what a drop
    /// that stopped before deleting left.
    fn remove_strays(&self) {
        if let Ok(entries) = fs::read_dir(&self.dir) {
            for entry in entries.filter_map(Result::ok) {
                let aside = entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.ends_with(DROPPING));
                if aside && let Err(error) = fs::remove_file(entry.path()) {
                    tracing::warn!(path = %entry.path().display(), %error, "a file a drop set aside was not removed");
                }
            }
        }
        for ordinal in self.ordinal_files() {
            if self.below_local(ordinal) && !self.has_any(self.chunks_of(ordinal)) {
                let path = self.dir.join(ordinal.to_string());
                if let Err(error) = fs::remove_file(&path) {
                    tracing::warn!(path = %path.display(), %error, "a file a drop left was not removed");
                }
            }
        }
    }

    /// Lets go of every local copy of what is in the pool below `to`, a
    /// segment boundary no higher than what is pushed: `local_from` rises to
    /// it, and every fetched chunk is forgotten. The new record is on the disk
    /// and the files below `to` are set aside before this answers, so a chunk
    /// fetched after it is kept in a file of its own; it answers the files
    /// set aside, which the caller deletes.
    pub fn drop_below(&self, to: u64) -> Result<Vec<PathBuf>, StoreError> {
        self.fetches_ended();
        let from = self.local_from();
        let local_from = if from == u64::MAX { from } else { from.max(to) };
        if local_from != from {
            self.save_state(
                &LayerState {
                    layer: self.name.clone(),
                    segment: self.segment,
                    chunk: self.chunk,
                    local_from,
                },
                Record::Synced,
            )?;
        }
        {
            let mut have_file = self.have_file.lock().map_err(|_| StoreError::Stopped)?;
            *have_file = None;
            let path = self.dir.join("have");
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(io(format!("removing {}", path.display()))(error)),
            }
        }
        {
            let mut have = self.have.write().map_err(|_| StoreError::Stopped)?;
            let pooled = local_from.min(u64::MAX - self.chunk).div_ceil(self.chunk);
            let words = if local_from == u64::MAX {
                have.len() as u64
            } else {
                pooled.div_ceil(64)
            };
            have.clear();
            have.extend((0..words).map(|_| AtomicU64::new(0)));
        }
        self.local_from.store(local_from, Ordering::Release);
        let doomed: Vec<u32> = self
            .ordinal_files()
            .into_iter()
            .filter(|ordinal| self.below_local(*ordinal))
            .collect();
        let mut files = self.files.write().map_err(|_| StoreError::Stopped)?;
        let mut aside = Vec::with_capacity(doomed.len());
        for ordinal in doomed {
            files.remove(&ordinal);
            let path = self.dir.join(ordinal.to_string());
            let set_aside = self.dir.join(format!("{ordinal}{DROPPING}"));
            fs::rename(&path, &set_aside)
                .map_err(io(format!("setting {} aside", path.display())))?;
            aside.push(set_aside);
        }
        Ok(aside)
    }

    /// How many segments of the log the pool holds for this layer.
    pub fn places_held(&self) -> u64 {
        self.places.read().map_or(0, |places| places.len() as u64)
    }

    /// How many of the log's segments `first` to `last` have a place in the
    /// pool.
    pub fn placed_between(&self, first: u32, last: u32) -> u64 {
        self.places
            .read()
            .map_or(0, |places| places.range(first..=last).count() as u64)
    }

    /// Every place of the pool the log holds.
    pub fn places(&self) -> Vec<PoolPlace> {
        self.places
            .read()
            .map(|places| places.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn set_place(&self, ordinal: u32, place: PoolPlace) {
        if let Ok(mut places) = self.places.write() {
            places.insert(ordinal, place);
        }
    }

    pub fn place(&self, ordinal: u32) -> Option<PoolPlace> {
        self.places.read().ok()?.get(&ordinal).cloned()
    }

    /// The segments of the log that have a place in the pool.
    pub fn placed(&self) -> Vec<u32> {
        self.places
            .read()
            .map(|places| places.keys().copied().collect())
            .unwrap_or_default()
    }

    /// Lets go of segment `ordinal` of the log: its local file is deleted and
    /// its place in the pool forgotten, and answered.
    pub fn give_back(&self, ordinal: u32) -> Result<Option<PoolPlace>, StoreError> {
        if let Ok(mut files) = self.files.write() {
            files.remove(&ordinal);
        }
        let path = self.dir.join(ordinal.to_string());
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io(format!("removing {}", path.display()))(error)),
        }
        Ok(self
            .places
            .write()
            .ok()
            .and_then(|mut places| places.remove(&ordinal)))
    }

    pub fn has_ordinal(&self, ordinal: u32) -> bool {
        let start = u64::from(ordinal) * self.segment;
        if start >= self.local_from() {
            self.dir.join(ordinal.to_string()).exists()
        } else {
            self.place(ordinal).is_some()
        }
    }

    /// The local file of segment `ordinal` as it is, for a read: one that is
    /// not there is a failure, never an empty file.
    fn existing(&self, ordinal: u32) -> Result<Arc<File>, StoreError> {
        if let Some(file) = self
            .files
            .read()
            .ok()
            .and_then(|files| files.get(&ordinal).cloned())
        {
            return Ok(file);
        }
        let mut files = self.files.write().map_err(|_| StoreError::Stopped)?;
        if let Some(file) = files.get(&ordinal) {
            return Ok(Arc::clone(file));
        }
        let path = self.dir.join(ordinal.to_string());
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(io(format!("opening {} to read it", path.display())))?;
        let file = Arc::new(file);
        files.insert(ordinal, Arc::clone(&file));
        Ok(file)
    }

    pub fn file(&self, ordinal: u32) -> Result<Arc<File>, StoreError> {
        if let Some(file) = self
            .files
            .read()
            .ok()
            .and_then(|files| files.get(&ordinal).cloned())
        {
            return Ok(file);
        }
        let mut files = self.files.write().map_err(|_| StoreError::Stopped)?;
        if let Some(file) = files.get(&ordinal) {
            return Ok(Arc::clone(file));
        }
        let path = self.dir.join(ordinal.to_string());
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(io(format!("opening {}", path.display())))?;
        if file
            .metadata()
            .map_err(io(format!("reading {}", path.display())))?
            .len()
            < self.segment
        {
            file.set_len(self.segment)
                .map_err(io(format!("sizing {}", path.display())))?;
        }
        let file = Arc::new(file);
        files.insert(ordinal, Arc::clone(&file));
        Ok(file)
    }

    pub fn write_local(&self, address: u64, data: &[u8]) -> Result<(), StoreError> {
        let ordinal = self.ordinal(address);
        self.file(ordinal)?
            .write_all_at(data, address % self.segment)
            .map_err(io(format!("writing layer {} locally", self.name)))
    }

    pub fn sync(&self, ordinal: u32) -> Result<(), StoreError> {
        self.file(ordinal)?
            .sync_data()
            .map_err(io(format!("syncing layer {} locally", self.name)))
    }

    pub fn read_local(&self, address: u64, into: &mut [u8]) -> Result<(), StoreError> {
        self.existing(self.ordinal(address))?
            .read_exact_at(into, address % self.segment)
            .map_err(io(format!("reading layer {} locally", self.name)))
    }

    pub fn pooled_chunks(&self) -> u64 {
        self.have
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len() as u64
            * 64
    }

    pub fn chunk_size(&self) -> u64 {
        self.chunk
    }

    pub fn ordinal(&self, address: u64) -> u32 {
        u32::try_from(address / self.segment).unwrap_or(u32::MAX)
    }

    pub fn read(self: &Arc<Self>, address: u64, into: &mut [u8]) -> Result<(), StoreError> {
        self.read_counted(address, into, &mut |_, _| {})
    }

    pub fn read_counted(
        self: &Arc<Self>,
        address: u64,
        into: &mut [u8],
        came: &mut dyn FnMut(u64, Came),
    ) -> Result<(), StoreError> {
        let mut done = 0;
        while done < into.len() {
            let at = address + done as u64;
            let chunk = at / self.chunk;
            let step = ((chunk + 1) * self.chunk - at).min((into.len() - done) as u64) as usize;
            let part = &mut into[done..done + step];
            if at >= self.local_from() {
                self.read_local(at, part)?;
            } else if self.has(chunk) {
                self.read_local(at, part)?;
                came(chunk, Came::Here);
            } else {
                came(chunk, self.fetched(chunk, at - chunk * self.chunk, part)?);
            }
            done += step;
        }
        Ok(())
    }

    /// Reads `into` from `address` as a read does, except that what is not
    /// here is read from the pool and not kept on this worker's disk: for the
    /// cleaner, which reads segments that are about to be given back.
    pub fn read_through(&self, address: u64, into: &mut [u8]) -> Result<(), StoreError> {
        let mut done = 0;
        while done < into.len() {
            let at = address + done as u64;
            let chunk = at / self.chunk;
            let step = ((chunk + 1) * self.chunk - at).min((into.len() - done) as u64) as usize;
            let part = &mut into[done..done + step];
            if at >= self.local_from() || self.has(chunk) {
                self.read_local(at, part)?;
            } else {
                let place = self
                    .place(self.ordinal(at))
                    .ok_or(StoreError::NoSegment(at))?;
                place.pool.read(place.at + at % self.segment, part)?;
            }
            done += step;
        }
        Ok(())
    }

    fn fetched(
        self: &Arc<Self>,
        chunk: u64,
        within: u64,
        into: &mut [u8],
    ) -> Result<Came, StoreError> {
        let asked = Instant::now();
        let Some((fetch, started)) = self.fetching(chunk, within, into.len() as u64)? else {
            self.read_local(chunk * self.chunk + within, into)?;
            return Ok(Came::Here);
        };
        let first = (within / GRAIN) as usize;
        let last = ((within + into.len() as u64 - 1) / GRAIN) as usize;
        let mut state = fetch.state.lock().map_err(|_| StoreError::Stopped)?;
        loop {
            let mut ready = true;
            for piece in &state.pieces[first..=last] {
                match piece {
                    PieceState::Here => {}
                    PieceState::Waiting => ready = false,
                    PieceState::Failed(failure) => return Err(failure.clone().into()),
                }
            }
            if ready {
                let from = within as usize;
                into.copy_from_slice(&state.data[from..from + into.len()]);
                return Ok(match started {
                    true => Came::Fetched(asked.elapsed()),
                    false => Came::Joined,
                });
            }
            state = fetch.arrived.wait(state).map_err(|_| StoreError::Stopped)?;
        }
    }

    fn fetching(
        self: &Arc<Self>,
        chunk: u64,
        within: u64,
        len: u64,
    ) -> Result<Option<(Arc<Fetch>, bool)>, StoreError> {
        let mut fetching = self.fetching.lock().map_err(|_| StoreError::Stopped)?;
        if let Some(fetch) = fetching.get(&chunk) {
            return Ok(Some((Arc::clone(fetch), false)));
        }
        if self.has(chunk) {
            return Ok(None);
        }
        let address = chunk * self.chunk;
        let ordinal = self.ordinal(address);
        let place = self.place(ordinal).ok_or(StoreError::NoSegment(address))?;
        let grains = self.chunk.div_ceil(GRAIN) as usize;
        let fetch = Arc::new(Fetch {
            chunk,
            started: Instant::now(),
            recorded: std::sync::atomic::AtomicBool::new(false),
            state: Mutex::new(FetchState {
                data: vec![0; self.chunk as usize],
                pieces: vec![PieceState::Waiting; grains],
            }),
            arrived: Condvar::new(),
        });
        fetching.insert(chunk, Arc::clone(&fetch));
        drop(fetching);
        let start = place.at + address % self.segment;
        for (from, to) in commands(self.chunk, within, len) {
            let store = Arc::clone(self);
            let fetch_then = Arc::clone(&fetch);
            place.pool.read_then(
                start + from,
                (to - from) as usize,
                Box::new(move |read| store.arrived(&fetch_then, from, read)),
            );
        }
        Ok(Some((fetch, true)))
    }

    fn arrived(
        self: &Arc<Self>,
        fetch: &Arc<Fetch>,
        from: u64,
        read: Result<Vec<u8>, PoolFailure>,
    ) {
        let Ok(mut state) = fetch.state.lock() else {
            return;
        };
        let first = (from / GRAIN) as usize;
        let mut fetched = None;
        let whole = match read {
            Ok(data) => {
                let at = from as usize;
                let len = data.len().min(state.data.len() - at);
                state.data[at..at + len].copy_from_slice(&data[..len]);
                let last = (from + len as u64).div_ceil(GRAIN) as usize;
                for grain in &mut state.pieces[first..last] {
                    *grain = PieceState::Here;
                }
                let done = state
                    .pieces
                    .iter()
                    .all(|piece| matches!(piece, PieceState::Here));
                if done
                    && !fetch
                        .recorded
                        .swap(true, std::sync::atomic::Ordering::AcqRel)
                {
                    fetched = Some(crate::metered::Moved::Bytes(self.chunk));
                }
                done
            }
            Err(failure) => {
                tracing::warn!(layer = self.name, chunk = fetch.chunk, %failure, "a piece of a chunk did not come");
                if !fetch
                    .recorded
                    .swap(true, std::sync::atomic::Ordering::AcqRel)
                {
                    fetched = Some(crate::metered::Moved::Failed);
                }
                state.pieces[first] = PieceState::Failed(failure);
                self.fetch_ended(fetch.chunk);
                false
            }
        };
        drop(state);
        if let Some(fetched) = fetched {
            crate::metered::fetched(fetched, fetch.started);
        }
        fetch.arrived.notify_all();
        if whole {
            let stored = Stored {
                store: Arc::clone(self),
                fetch: Arc::clone(fetch),
            };
            let sent = self.writer.lock().map(|writer| writer.send(stored).is_ok());
            if !matches!(sent, Ok(true)) {
                self.fetch_ended(fetch.chunk);
            }
        }
    }

    /// Keeps a fetched chunk here; answers whether it was kept.
    fn keep(&self, fetch: &Fetch) -> bool {
        let kept = self.keep_chunk(fetch);
        if let Err(error) = &kept {
            tracing::warn!(layer = self.name, chunk = fetch.chunk, %error, "a fetched chunk was not kept");
        }
        self.fetch_ended(fetch.chunk);
        kept.is_ok()
    }

    pub(super) fn fetch_ended(&self, chunk: u64) {
        if let Ok(mut fetching) = self.fetching.lock() {
            fetching.remove(&chunk);
        }
        self.fetched.notify_all();
    }

    pub fn fetches_ended(&self) {
        let Ok(mut fetching) = self.fetching.lock() else {
            return;
        };
        while !fetching.is_empty() {
            fetching = match self.fetched.wait(fetching) {
                Ok(fetching) => fetching,
                Err(_) => return,
            };
        }
    }

    fn keep_chunk(&self, fetch: &Fetch) -> Result<(), StoreError> {
        let address = fetch.chunk * self.chunk;
        {
            let state = fetch.state.lock().map_err(|_| StoreError::Stopped)?;
            self.write_local(address, &state.data)?;
        }
        self.sync(self.ordinal(address))?;
        let mut have = self.have_file.lock().map_err(|_| StoreError::Stopped)?;
        if have.is_none() {
            let path = self.dir.join("have");
            *have = Some(
                OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(&path)
                    .map_err(io(format!("opening {}", path.display())))?,
            );
        }
        if let Some(file) = have.as_mut() {
            file.write_all(&encode_have(fetch.chunk))
                .map_err(io(format!(
                    "recording chunk {} of {}",
                    fetch.chunk, self.name
                )))?;
        }
        self.mark(fetch.chunk);
        Ok(())
    }

    pub fn segment_size(&self) -> u64 {
        self.segment
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Event {
        Synced,
        Cached,
    }

    thread_local! {
        static EVENTS: std::cell::RefCell<Vec<Event>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    pub(super) fn synced() {
        EVENTS.with(|events| events.borrow_mut().push(Event::Synced));
    }

    pub(super) fn cached() {
        EVENTS.with(|events| events.borrow_mut().push(Event::Cached));
    }

    fn events_of(work: impl FnOnce()) -> Vec<Event> {
        let before = EVENTS.with(|events| events.borrow().len());
        work();
        EVENTS.with(|events| events.borrow()[before..].to_vec())
    }

    fn syncs_of(work: impl FnOnce()) -> usize {
        events_of(work)
            .iter()
            .filter(|event| **event == Event::Synced)
            .count()
    }

    const RECORDED_SEGMENT: u64 = 1 << 20;
    const RECORDED_CHUNK: u64 = RECORDED_SEGMENT / 2;

    fn opened(root: &Path, name: &str, opening: Opening) -> Arc<LayerStore> {
        LayerStore::open(
            root,
            name,
            RECORDED_SEGMENT,
            RECORDED_CHUNK,
            opening,
            chunk_writer(Arc::default()).chunks,
        )
        .expect("the store opens")
        .expect("the store is there")
    }

    /// A live layer's record is synced, file and directory, as it always
    /// was; a whole layer's record opened from the pool is not.
    #[test]
    fn a_live_layers_record_is_synced_and_a_whole_layers_from_the_pool_is_not() {
        let root = tempfile::tempdir().expect("a temporary directory");
        let pooled = Opening::Pooled {
            end: 2 * RECORDED_SEGMENT,
        };
        let mut live = None;
        let fresh =
            syncs_of(|| live = Some(opened(root.path(), "v-0", Opening::Fresh { local_from: 0 })));
        assert_eq!(fresh, 2, "a fresh layer's record and its directory");
        let live = live.expect("the live layer");
        live.write_local(4096, &[7; 4096]).expect("a local write");
        let dropped = syncs_of(|| {
            live.drop_below(RECORDED_SEGMENT)
                .expect("the drop is recorded");
        });
        assert_eq!(dropped, 2, "a drop's record and its directory");
        drop(live);
        let recovered = syncs_of(|| {
            assert_eq!(
                opened(root.path(), "v-0", Opening::Recover).local_from(),
                RECORDED_SEGMENT
            );
        });
        assert_eq!(recovered, 0, "a recovered layer's record is as it was");
        let again = syncs_of(|| {
            opened(root.path(), "v-0", Opening::Fresh { local_from: 0 });
        });
        assert_eq!(again, 2, "a fresh layer over an old directory");
        let whole = syncs_of(|| {
            opened(root.path(), "v-1", pooled);
        });
        assert_eq!(whole, 0, "a whole layer opened from the pool");
        let reopened = syncs_of(|| {
            opened(root.path(), "v-1", pooled);
        });
        assert_eq!(reopened, 0, "and opened again over its record");
    }

    /// A directory of an older use of the layer (another chunk size), with
    /// its chunks and `have`, is cleared by a whole layer's open, and the
    /// clearing is synced, through the directory's parent, before the new
    /// record is written: no crash leaves the new record beside the old
    /// `have`. A directory just made is not synced.
    #[test]
    fn a_whole_layers_open_syncs_the_clearing_of_an_older_use_before_its_record() {
        let root = tempfile::tempdir().expect("a temporary directory");
        let pooled = Opening::Pooled {
            end: 2 * RECORDED_SEGMENT,
        };
        let dir = {
            let older = LayerStore::open(
                root.path(),
                "v-1",
                RECORDED_SEGMENT,
                RECORDED_CHUNK / 2,
                pooled,
                chunk_writer(Arc::default()).chunks,
            )
            .expect("the store opens")
            .expect("the store is there");
            fs::write(older.dir().join("0"), vec![7; RECORDED_CHUNK as usize])
                .expect("an older use's chunks");
            fs::write(
                older.dir().join("have"),
                [encode_have(0), encode_have(1)].concat(),
            )
            .expect("their record");
            older.dir().to_owned()
        };
        let mut store = None;
        let events = events_of(|| store = Some(opened(root.path(), "v-1", pooled)));
        assert_eq!(
            events,
            [Event::Synced, Event::Cached],
            "the clearing is synced before the record is written"
        );
        let store = store.expect("the store");
        assert!(!store.has(0) && !store.has(1), "no older chunk is had");
        let left: Vec<String> = fs::read_dir(&dir)
            .expect("the directory")
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .into_string()
                    .expect("a name")
            })
            .collect();
        assert_eq!(left, ["layer"], "the older use is cleared");
        let made = events_of(|| {
            opened(root.path(), "v-2", pooled);
        });
        assert_eq!(made, [Event::Cached], "a directory just made is not synced");
    }

    /// A whole layer's chunk recorded in `have` whose file a crash lost (its
    /// directory entry was not on the disk) is not had when the layer opens
    /// again, and the record forgets it; the chunk whose file is there is.
    #[test]
    fn a_whole_layers_chunk_whose_file_a_crash_lost_is_dropped_from_have() {
        let root = tempfile::tempdir().expect("a temporary directory");
        let pooled = Opening::Pooled {
            end: 2 * RECORDED_SEGMENT,
        };
        let dir = {
            let store = opened(root.path(), "v-1", pooled);
            fs::write(store.dir().join("0"), vec![7; RECORDED_CHUNK as usize])
                .expect("a fetched chunk");
            fs::write(
                store.dir().join("have"),
                [encode_have(0), encode_have(2)].concat(),
            )
            .expect("two chunks recorded, the second in segment 1, whose file is lost");
            store.dir().to_owned()
        };
        let store = opened(root.path(), "v-1", pooled);
        assert!(store.has(0), "the chunk whose file is there is had");
        assert!(!store.has(2), "the chunk whose file is lost is not");
        let records = fs::read(dir.join("have")).expect("the have record");
        let left: Vec<u64> = records
            .as_chunks::<HAVE_BYTES>()
            .0
            .iter()
            .map_while(|record| decode_have(record))
            .collect();
        assert_eq!(left, vec![0], "the record forgets it");
    }

    fn garbage(seed: u64, len: usize) -> Vec<u8> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect()
    }

    /// What a crash can leave of a whole layer's record written without a
    /// sync: none, empty, any prefix, the new bytes over an older record's or
    /// the older under the new (a record of one layer has one length), an
    /// older record whole, and garbage. Each is read as one of the records
    /// written whole, or as none.
    fn crash_states(new: &LayerState, older: &[LayerState]) -> Vec<Option<Vec<u8>>> {
        let bytes = new.encode();
        let mut states = vec![None, Some(Vec::new()), Some(bytes.clone())];
        states.extend((1..bytes.len()).map(|len| Some(bytes[..len].to_vec())));
        for old in older {
            let old = old.encode();
            assert_eq!(
                old.len(),
                bytes.len(),
                "one layer's records have one length"
            );
            states.push(Some(old.clone()));
            for at in 1..bytes.len() {
                states.push(Some([&bytes[..at], &old[at..]].concat()));
                states.push(Some([&old[..at], &bytes[at..]].concat()));
            }
        }
        for seed in 0..64 {
            states.push(Some(garbage(seed, seed as usize % (bytes.len() + 8))));
            states.push(Some(garbage(seed, bytes.len())));
        }
        states
    }

    /// No prefix of a record, and no mix of a record and an older one, is read
    /// as a record: the length it names counts the whole record, and the CRC
    /// covers every byte but its own. Garbage is refused as well.
    #[test]
    fn a_torn_or_mixed_record_never_decodes_as_a_record_it_is_not() {
        let new = LayerState {
            layer: "v-1".to_owned(),
            segment: RECORDED_SEGMENT,
            chunk: RECORDED_CHUNK,
            local_from: u64::MAX,
        };
        let older = [
            LayerState {
                local_from: 0,
                ..new.clone()
            },
            LayerState {
                local_from: RECORDED_SEGMENT,
                ..new.clone()
            },
            LayerState {
                chunk: RECORDED_CHUNK / 2,
                ..new.clone()
            },
        ];
        for state in crash_states(&new, &older).into_iter().flatten() {
            if let Ok(decoded) = LayerState::decode(&state) {
                assert!(
                    state == new.encode() && decoded == new
                        || older
                            .iter()
                            .any(|old| state == old.encode() && decoded == *old),
                    "{state:?} decodes as {decoded:?}"
                );
            }
        }
        for seed in 0..100_000 {
            let bytes = garbage(seed, 39);
            assert!(LayerState::decode(&bytes).is_err(), "{bytes:?}");
        }
    }

    /// A whole layer's directory, with a chunk fetched and recorded kept,
    /// whose record a crash left in each state it can: the next open either
    /// reads the record, which is then true of the directory, and keeps the
    /// chunk, or reads none and clears the directory before it is used.
    #[test]
    fn a_whole_layers_record_left_by_a_crash_is_true_or_the_directory_is_cleared() {
        let root = tempfile::tempdir().expect("a temporary directory");
        let pooled = Opening::Pooled {
            end: 2 * RECORDED_SEGMENT,
        };
        let new = LayerState {
            layer: "v-1".to_owned(),
            segment: RECORDED_SEGMENT,
            chunk: RECORDED_CHUNK,
            local_from: u64::MAX,
        };
        let older = [
            LayerState {
                chunk: RECORDED_CHUNK / 2,
                ..new.clone()
            },
            LayerState {
                segment: 2 * RECORDED_SEGMENT,
                ..new.clone()
            },
        ];
        for state in crash_states(&new, &older) {
            let dir = {
                let store = opened(root.path(), "v-1", pooled);
                fs::write(store.dir().join("0"), vec![7; RECORDED_CHUNK as usize])
                    .expect("a fetched chunk");
                fs::write(store.dir().join("have"), encode_have(0)).expect("its record");
                store.dir().to_owned()
            };
            match &state {
                None => fs::remove_file(dir.join("layer")).expect("no record"),
                Some(bytes) => fs::write(dir.join("layer"), bytes).expect("a record"),
            }
            let store = opened(root.path(), "v-1", pooled);
            let read = state.as_deref().map(LayerState::decode);
            let mut left: Vec<String> = fs::read_dir(&dir)
                .expect("the directory")
                .map(|entry| {
                    entry
                        .expect("an entry")
                        .file_name()
                        .into_string()
                        .expect("a name")
                })
                .collect();
            left.sort();
            if read == Some(Ok(new.clone())) {
                assert!(store.has(0), "the chunk under a true record is kept");
                assert_eq!(left, ["0", "have", "layer"]);
            } else {
                assert!(!store.has(0), "{state:?}: no chunk is had");
                assert_eq!(left, ["layer"], "{state:?}: the directory is cleared");
            }
            assert_eq!(store.local_from(), u64::MAX);
            assert_eq!(
                LayerState::decode(&fs::read(dir.join("layer")).expect("the record")),
                Ok(new.clone()),
                "{state:?}: the record is the open's"
            );
            fs::remove_dir_all(&dir).expect("the next state starts clean");
        }
    }

    #[test]
    fn a_name_comes_back_from_its_escaped_file_name_and_nothing_else_does() {
        for name in ["v-0", "point_1", "disk.2026/a b", "é"] {
            assert_eq!(unescaped(&escaped(name)).as_deref(), Some(name));
        }
        for file in ["", "v.new", "%2", "%zz", "%2E", "%61"] {
            assert_eq!(unescaped(file), None, "{file}");
        }
    }

    #[test]
    fn a_chunk_is_fetched_once_with_the_asked_bytes_first_in_commands_of_at_most_one_mib() {
        for (within, len) in [
            (0, 4096),
            (9 << 20, 4096),
            (5 << 20, 3 << 20),
            ((16 << 20) - 4096, 4096),
            (0, 16 << 20),
        ] {
            let commands = commands(16 << 20, within, len);
            assert!(commands[0].0 <= within && within < commands[0].1);
            assert!(
                commands
                    .iter()
                    .all(|(from, to)| from < to && to - from <= PIECE)
            );
            let mut sorted = commands.clone();
            sorted.sort();
            let mut at = 0;
            for (from, to) in sorted {
                assert_eq!(from, at);
                at = to;
            }
            assert_eq!(at, 16 << 20);
        }
        assert_eq!(
            commands(16 << 20, 9 << 20, 4096)[0],
            (9 << 20, (9 << 20) + GRAIN)
        );
    }

    #[test]
    fn a_drop_that_stops_before_deleting_leaves_files_the_next_open_removes() {
        const SEGMENT: u64 = 1 << 20;
        let root = tempfile::tempdir().expect("a temporary directory");
        let open = |opening| {
            LayerStore::open(
                root.path(),
                "v-0",
                SEGMENT,
                SEGMENT / 2,
                opening,
                chunk_writer(Arc::default()).chunks,
            )
            .expect("the store opens")
            .expect("the store is there")
        };
        let store = open(Opening::Fresh { local_from: 0 });
        for ordinal in 0..3u64 {
            store
                .write_local(ordinal * SEGMENT + 4096, &[7; 4096])
                .expect("a local write");
        }
        let doomed = store.drop_below(2 * SEGMENT).expect("the drop is recorded");
        assert_eq!(doomed.len(), 2, "{doomed:?}");
        assert!(doomed.iter().all(|path| path.exists()));
        drop(store);

        let store = open(Opening::Recover);
        assert_eq!(
            store.local_from(),
            2 * SEGMENT,
            "the drop's record survives"
        );
        assert!(
            doomed.iter().all(|path| !path.exists()),
            "the files the drop left are removed when the store opens again"
        );
        assert!(
            store.dir().join("2").exists(),
            "what is above local_from stays"
        );
        let mut read = [0; 4096];
        store
            .read_local(2 * SEGMENT + 4096, &mut read)
            .expect("a local read");
        assert_eq!(read, [7; 4096]);
    }

    #[test]
    fn a_chunk_recorded_kept_whose_file_is_gone_is_forgotten_when_the_store_opens() {
        const SEGMENT: u64 = 1 << 20;
        let root = tempfile::tempdir().expect("a temporary directory");
        let open = |opening| {
            LayerStore::open(
                root.path(),
                "v-0",
                SEGMENT,
                SEGMENT / 2,
                opening,
                chunk_writer(Arc::default()).chunks,
            )
            .expect("the store opens")
            .expect("the store is there")
        };
        let store = open(Opening::Fresh { local_from: 0 });
        for ordinal in 0..3u64 {
            store
                .write_local(ordinal * SEGMENT, &[7; 4096])
                .expect("a local write");
        }
        let aside = store.drop_below(3 * SEGMENT).expect("the drop is recorded");
        assert!(
            (0..3).all(|ordinal| !store.dir().join(ordinal.to_string()).exists()),
            "the files below the drop are set aside before it answers"
        );
        store
            .write_local(SEGMENT, &[8; 4096])
            .expect("a chunk kept after the drop");
        let records: Vec<u8> = [0u64, 2, 3].into_iter().flat_map(encode_have).collect();
        fs::write(store.dir().join("have"), records).expect("a have record");
        for path in aside {
            fs::remove_file(path).expect("the files set aside are deleted");
        }
        drop(store);

        let store = open(Opening::Recover);
        assert!(!store.has(0), "a chunk whose file is gone is not had");
        assert!(
            store.has(2) && store.has(3),
            "a chunk whose file is there is"
        );
        let records = fs::read(store.dir().join("have")).expect("the have record");
        let left: Vec<u64> = records
            .as_chunks::<HAVE_BYTES>()
            .0
            .iter()
            .map_while(|record| decode_have(record))
            .collect();
        assert_eq!(left, vec![2, 3], "the record forgets it too");
    }

    fn pooled_store(
        root: &Path,
        writer: mpsc::Sender<Stored>,
        bytes: &[u8],
    ) -> (Arc<LayerStore>, tempfile::TempDir) {
        use super::super::cluster::{NodeName, PoolName, Segment, Use};
        use super::super::place::Pools;
        use super::super::pool::{FilePool, PoolIo};
        const SEGMENT: u64 = 1 << 20;
        let pooled = tempfile::tempdir().expect("a temporary directory");
        let pool: Arc<dyn PoolIo> = Arc::new(
            FilePool::create(&pooled.path().join("pool"), 4 * SEGMENT, 512).expect("a file pool"),
        );
        pool.write(0, bytes)
            .expect("the pool takes the layer's bytes");
        let pools = Pools::new(
            NodeName::from("worker-0"),
            SEGMENT,
            HashMap::from([(PoolName::from("pool-a"), pool)]),
        )
        .expect("the pools");
        let place = pools
            .place(&Segment {
                on: PoolName::from("pool-a"),
                at: 0,
                usage: Use::Free,
            })
            .expect("a place");
        let store = LayerStore::open(
            root,
            "v-0",
            SEGMENT,
            SEGMENT / 4,
            Opening::Pooled { end: SEGMENT },
            writer,
        )
        .expect("the store opens")
        .expect("the store is there");
        store.set_place(0, place);
        (store, pooled)
    }

    #[test]
    fn a_drop_waits_for_a_fetched_chunk_being_kept_so_the_next_read_brings_it_from_the_pool_again()
    {
        let root = tempfile::tempdir().expect("a temporary directory");
        let bytes: Vec<u8> = (0..1u32 << 20).map(|at| (at % 251) as u8 + 1).collect();
        let (writer, kept) = mpsc::channel::<Stored>();
        let (store, _pool) = pooled_store(root.path(), writer, &bytes);
        let mut read = vec![0; 4096];
        store.read(8192, &mut read).expect("a read from the pool");
        assert_eq!(
            read,
            bytes[8192..8192 + 4096],
            "the read has the pool's bytes"
        );
        let stored = kept
            .recv_timeout(Duration::from_secs(5))
            .expect("the fetched chunk waits to be kept");

        let dropping = {
            let store = Arc::clone(&store);
            std::thread::spawn(move || store.drop_below(0).expect("the drop"))
        };
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !dropping.is_finished(),
            "the drop waits for the chunk that is being kept"
        );
        let _ = stored.store.keep(&stored.fetch);
        let doomed = dropping
            .join()
            .expect("the drop ends once the chunk is kept");
        for path in &doomed {
            fs::remove_file(path).expect("the dropped file is deleted");
        }
        assert!(!doomed.is_empty(), "the kept chunk's file is dropped");

        let mut again = vec![0; 4096];
        store
            .read(8192, &mut again)
            .expect("a read after the drop goes to the pool");
        assert_eq!(
            again,
            bytes[8192..8192 + 4096],
            "the pool's bytes, never zeros"
        );
    }

    #[test]
    fn a_read_of_a_local_file_that_is_not_there_fails_and_gives_no_zeros() {
        const SEGMENT: u64 = 1 << 20;
        let root = tempfile::tempdir().expect("a temporary directory");
        let store = LayerStore::open(
            root.path(),
            "v-0",
            SEGMENT,
            SEGMENT / 2,
            Opening::Fresh { local_from: 0 },
            chunk_writer(Arc::default()).chunks,
        )
        .expect("the store opens")
        .expect("the store is there");
        let mut read = [0xaa; 4096];
        assert!(
            store.read_local(SEGMENT + 4096, &mut read).is_err(),
            "reading a segment that has no local file fails"
        );
        assert!(!store.dir().join("1").exists(), "a read makes no file");
    }
}
