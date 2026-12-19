use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::mem::DropGuard;
use std::path::PathBuf;
use std::sync::PoisonError;

use super::EngineError;
use super::cluster::{AnyLayer, PointId, SeenFile, Told};
use super::engine::Engine;
use super::format::{AssetsPart, BLOCK, BLOCK_U64, SegmentKind, StateHeader, data_crc, tag};
use super::pin::Said;
use super::place::{PoolPlace, Stream, flush_all};
use super::store::escaped;

const MAX_STATE: u64 = 1 << 30;
const TRIES: u32 = 3;

impl Engine {
    pub fn keep_state(&self, point: &PointId, state: &[u8]) -> Result<(), EngineError> {
        self.keep_state_seeing(point, state, None)
    }

    /// Keeps `point`'s state in the pool and, beside it, the assets the
    /// state was taken on, with the blocks of zeros they hold left out.
    pub fn keep_state_seeing(
        &self,
        point: &PointId,
        state: &[u8],
        seen: Option<&SeenFile>,
    ) -> Result<(), EngineError> {
        let started = std::time::Instant::now();
        let any = AnyLayer::State(point.clone());
        self.keeping
            .lock()
            .map_err(|_| EngineError::Stopped)?
            .insert(point.clone());
        let _keeping = DropGuard::new(point, |point| {
            self.keeping
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(point);
        });
        let len = state.len() as u64;
        if len > MAX_STATE {
            return Err(EngineError::Invalid(format!(
                "the state of point {point} is {len} bytes, more than the {MAX_STATE} a state may be"
            )));
        }
        let segments = self.shared.cluster.state_to_write(point)?;
        let found = self.shared.pools.find(&any, &segments)?;
        if found.sealed > 0 || found.held_elsewhere > 0 {
            return match self.read_state(point, &found.state) {
                Ok(kept) if kept == state => {
                    self.shared.tell(Told::Kept {
                        point: point.clone(),
                        of: None,
                    });
                    Ok(())
                }
                Ok(_) | Err(_) => Err(EngineError::Invalid(format!(
                    "point {point} has another state in the pool already"
                ))),
            };
        }
        let assets = seen.map(packed).transpose()?;
        let state_bytes = len.next_multiple_of(BLOCK_U64);
        let assets_bytes = assets.as_ref().map_or(0, |(_, bytes)| bytes.len() as u64);
        let layout = self.state_layout();
        let mut strays = found.stray_places(&self.shared.pools)?;
        let knows_all = found.state.is_empty();
        let mut places = found.state;
        for ordinal in 0..layout.segments_for(BLOCK_U64 + state_bytes + assets_bytes) {
            if let Entry::Vacant(vacant) = places.entry(ordinal) {
                let place = match strays.pop() {
                    Some(stray) => {
                        match self.shared.pools.retake(
                            stray.clone(),
                            SegmentKind::State,
                            ordinal,
                            &any,
                        ) {
                            Ok(place) => place,
                            Err(error) => {
                                strays.push(stray);
                                return Err(error);
                            }
                        }
                    }
                    None => {
                        let segment = self.shared.cluster.segment(any.clone())?;
                        let granted = self.shared.pools.place(&segment)?;
                        match self
                            .shared
                            .pools
                            .take(segment, SegmentKind::State, ordinal, &any)
                        {
                            Ok(place) => place,
                            Err(error) => {
                                strays.push(granted);
                                return Err(error);
                            }
                        }
                    }
                };
                vacant.insert(place);
            }
        }
        let mut stream = StateHeader {
            tag: tag(point.as_str()),
            len,
            crc: data_crc(state),
            assets: assets.as_ref().map(|(part, _)| *part),
        }
        .encode();
        stream.extend_from_slice(state);
        stream.resize(stream.len().next_multiple_of(BLOCK), 0);
        if let Some((_, bytes)) = &assets {
            stream.extend_from_slice(bytes);
        }
        let all: Vec<&PoolPlace> = places.values().collect();
        let mut tries = 0;
        loop {
            let mark = self.shared.pools.mark();
            let written = layout
                .write(&places, 0, &stream)
                .and_then(|()| flush_all(&all, mark).map_err(EngineError::from));
            match written {
                Ok(()) => break,
                Err(EngineError::Pool(failure)) if tries < TRIES => {
                    tracing::warn!(%point, %failure, "a point's state was not made safe; writing it again");
                    tries += 1;
                }
                Err(error) => return Err(error),
            }
        }
        tracing::info!(%point, bytes = len, assets = ?seen.map(|seen| &seen.assets), assets_bytes, segments = places.len(), took = ?started.elapsed(), "a point's state is in the pool");
        let asked = match self.shared.cluster.state_to_write(point) {
            Ok(segments) => Some(segments),
            Err(error) => {
                tracing::warn!(%point, %error, "the places held for a point's state are not known again: only those its writing did not use are given back");
                None
            }
        };
        self.give_back_unwritten(&any, asked, &places, &strays);
        let of = knows_all.then(|| {
            places
                .values()
                .map(|place| (place.name.clone(), place.at))
                .collect()
        });
        self.shared.tell(Told::Kept {
            point: point.clone(),
            of,
        });
        Ok(())
    }

    pub fn fetch_state(&self, point: &PointId) -> Result<Vec<u8>, EngineError> {
        Ok(self.fetch_state_seeing(point, false)?.0)
    }

    /// Brings `point`'s state from the pool and, when `seen`, the assets it
    /// was taken on as well, as a file on this worker.
    pub fn fetch_state_seeing(
        &self,
        point: &PointId,
        seen: bool,
    ) -> Result<(Vec<u8>, Option<SeenFile>), EngineError> {
        let any = AnyLayer::State(point.clone());
        let (state, header, mut places) = match self.local_state(point) {
            Some((state, header)) => (state, header, None),
            None => {
                let segments = self.shared.cluster.state(point)?;
                let found = self.shared.pools.find(&any, &segments)?;
                let (state, header) = self.read_state_with(point, &found.state)?;
                (state, header, Some(found.state))
            }
        };
        let seen = match (seen, header.assets) {
            (true, Some(part)) => Some(match self.assets_here(point, &part)? {
                Some(seen) => seen,
                None => {
                    let places = match places.take() {
                        Some(places) => places,
                        None => {
                            let segments = self.shared.cluster.state(point)?;
                            self.shared.pools.find(&any, &segments)?.state
                        }
                    };
                    self.read_assets(point, &places, &header, &part)?
                }
            }),
            (true, None) => {
                tracing::info!(%point, "the point's state names no assets kept beside it");
                None
            }
            (false, _) => None,
        };
        tracing::info!(%point, bytes = state.len(), assets = ?seen.as_ref().map(|seen| &seen.assets), "a point's state was brought from the pool");
        self.shared.tell(Told::Fetched {
            point: point.clone(),
            state: state.clone(),
            seen: seen.clone(),
        });
        Ok((state, seen))
    }

    fn read_assets(
        &self,
        point: &PointId,
        places: &BTreeMap<u32, PoolPlace>,
        header: &StateHeader,
        part: &AssetsPart,
    ) -> Result<SeenFile, EngineError> {
        let any = AnyLayer::State(point.clone());
        let (name, directory, file) = self.assets_file(point, part)?;
        let at = BLOCK_U64 + header.len.next_multiple_of(BLOCK_U64);
        let layout = self.state_layout();
        let wanted = layout.segments_for(at + part.len);
        if (0..wanted).any(|ordinal| !places.contains_key(&ordinal)) {
            return Err(EngineError::NotWhole(any));
        }
        let mut bytes = vec![0; part.len as usize];
        layout.read(places, at, &mut bytes)?;
        if data_crc(&bytes) != part.crc {
            return Err(EngineError::Corrupt(
                any,
                "the assets beside it do not match their checksum".to_owned(),
            ));
        }
        let written = unpacked(&bytes, &directory, &file);
        written.map_err(|source| EngineError::Io {
            what: format!("writing the assets {name} into {}", directory.display()),
            source,
        })?;
        Ok(SeenFile { assets: name, file })
    }

    /// The name of the assets `part` names, the directory the assets seen
    /// here are in, and their file there.
    fn assets_file(
        &self,
        point: &PointId,
        part: &AssetsPart,
    ) -> Result<(String, PathBuf, PathBuf), EngineError> {
        let name = std::str::from_utf8(&part.name)
            .ok()
            .filter(|name| name.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .ok_or_else(|| {
                EngineError::Corrupt(
                    AnyLayer::State(point.clone()),
                    "the assets beside it are named wrongly".to_owned(),
                )
            })?
            .to_owned();
        let directory = self.shared.memory_root.with_file_name("seen");
        let file = directory.join(format!("{name}.assets"));
        Ok((name, directory, file))
    }

    /// The assets `part` names, when they are on this worker already.
    fn assets_here(
        &self,
        point: &PointId,
        part: &AssetsPart,
    ) -> Result<Option<SeenFile>, EngineError> {
        let (name, _, file) = self.assets_file(point, part)?;
        Ok(file.exists().then_some(SeenFile { assets: name, file }))
    }

    fn pinned_state_file(&self, point: &PointId) -> PathBuf {
        self.shared
            .memory_root
            .with_file_name("pinned-states")
            .join(escaped(point.as_str()))
    }

    /// `point`'s state as its pin keeps it on this worker, when it is
    /// pinned and its copy here reads whole.
    fn local_state(&self, point: &PointId) -> Option<(Vec<u8>, StateHeader)> {
        if !self.is_state_pinned(point) {
            return None;
        }
        let bytes = std::fs::read(self.pinned_state_file(point)).ok()?;
        let header = StateHeader::decode(bytes.get(..BLOCK)?).ok()?;
        if header.tag != tag(point.as_str()) || header.len > MAX_STATE {
            return None;
        }
        let state = bytes.get(BLOCK..BLOCK + usize::try_from(header.len).ok()?)?;
        (data_crc(state) == header.crc).then(|| (state.to_vec(), header))
    }

    /// Whether pinned `point`'s state is whole here: itself, and the assets
    /// it was taken on.
    pub(super) fn pinned_state_here(&self, point: &PointId) -> bool {
        self.local_state(point)
            .is_some_and(|(_, header)| match header.assets {
                Some(part) => self
                    .assets_here(point, &part)
                    .is_ok_and(|here| here.is_some()),
                None => true,
            })
    }

    /// Brings pinned `point`'s state, and the assets it was taken on, from
    /// the pool to this worker's disk, unless the disk is tight; answers how
    /// far it is.
    pub(super) fn bring_pinned_state(&self, point: &PointId) -> Said {
        if self.pinned_state_here(point) {
            return Said::WHOLE;
        }
        match self.fetch_pinned_state(point) {
            Ok(said) => said,
            Err(error) => {
                tracing::info!(%point, %error, "a pinned point's state did not come");
                Said::COMING
            }
        }
    }

    fn fetch_pinned_state(&self, point: &PointId) -> Result<Said, EngineError> {
        let any = AnyLayer::State(point.clone());
        let segments = self.shared.cluster.state(point)?;
        let places = self.shared.pools.find(&any, &segments)?.state;
        if self.tight.load(std::sync::atomic::Ordering::Acquire) {
            let header = self.read_state_header(point, &places)?;
            let assets = match header.assets {
                Some(part) if self.assets_here(point, &part)?.is_none() => part.len,
                Some(_) | None => 0,
            };
            return Ok(Said {
                whole: false,
                lacks: BLOCK_U64 + header.len.next_multiple_of(BLOCK_U64) + assets,
            });
        }
        let (state, header) = virtax_pool::in_background(|| self.read_state_with(point, &places))?;
        if let Some(part) = header.assets
            && self.assets_here(point, &part)?.is_none()
        {
            virtax_pool::in_background(|| self.read_assets(point, &places, &header, &part))?;
        }
        let file = self.pinned_state_file(point);
        let mut kept = header.encode();
        kept.extend_from_slice(&state);
        write_whole(&file, &kept).map_err(|source| EngineError::Io {
            what: format!(
                "keeping the pinned state of point {point} in {}",
                file.display()
            ),
            source,
        })?;
        if !self.is_state_pinned(point) {
            self.unpin_state(point);
            return Ok(Said::COMING);
        }
        Ok(Said::WHOLE)
    }

    /// Lets go of the copy of `point`'s state its pin kept here; the assets
    /// it was taken on stay, as every assets seen here do.
    pub(super) fn unpin_state(&self, point: &PointId) {
        let file = self.pinned_state_file(point);
        match std::fs::remove_file(&file) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(%point, file = %file.display(), %error, "an unpinned state's copy was not removed")
            }
        }
    }

    fn state_layout(&self) -> Stream {
        Stream {
            segment: self.shared.segment,
        }
    }

    fn read_state(
        &self,
        point: &PointId,
        places: &BTreeMap<u32, PoolPlace>,
    ) -> Result<Vec<u8>, EngineError> {
        Ok(self.read_state_with(point, places)?.0)
    }

    fn read_state_header(
        &self,
        point: &PointId,
        places: &BTreeMap<u32, PoolPlace>,
    ) -> Result<StateHeader, EngineError> {
        let not_whole = || EngineError::NotWhole(AnyLayer::State(point.clone()));
        if !places.contains_key(&0) {
            return Err(not_whole());
        }
        let mut head = vec![0; BLOCK];
        self.state_layout().read(places, 0, &mut head)?;
        let header = StateHeader::decode(&head).map_err(|_| not_whole())?;
        if header.tag != tag(point.as_str()) || header.len > MAX_STATE {
            return Err(not_whole());
        }
        Ok(header)
    }

    fn read_state_with(
        &self,
        point: &PointId,
        places: &BTreeMap<u32, PoolPlace>,
    ) -> Result<(Vec<u8>, StateHeader), EngineError> {
        let any = AnyLayer::State(point.clone());
        let not_whole = || EngineError::NotWhole(any.clone());
        let header = self.read_state_header(point, places)?;
        let layout = self.state_layout();
        let wanted = layout.segments_for(BLOCK_U64 + header.len);
        if (0..wanted).any(|ordinal| !places.contains_key(&ordinal)) {
            return Err(not_whole());
        }
        let mut state = vec![0; header.len.next_multiple_of(BLOCK_U64) as usize];
        layout.read(places, BLOCK_U64, &mut state)?;
        state.truncate(header.len as usize);
        if data_crc(&state) != header.crc {
            return Err(EngineError::Corrupt(
                any,
                "it does not match its checksum".to_owned(),
            ));
        }
        Ok((state, header))
    }
}

const PACKED: &[u8; 4] = b"VXAS";
const EXTENT: usize = 16;

fn io_error(what: String) -> impl FnOnce(std::io::Error) -> EngineError {
    move |source| EngineError::Io { what, source }
}

/// The parts of a file that hold data, by asking the file system where its
/// holes are; the whole file when it cannot say.
fn extents(file: &std::fs::File, len: u64) -> Vec<(u64, u64)> {
    use std::os::fd::AsRawFd;
    let fd = file.as_raw_fd();
    let mut found = Vec::new();
    let mut at = 0u64;
    while at < len {
        // SAFETY: lseek takes a descriptor this function borrows and no pointer.
        let data = unsafe { libc::lseek(fd, at as libc::off_t, libc::SEEK_DATA) };
        if data < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::ENXIO) {
                break;
            }
            return vec![(0, len)];
        }
        // SAFETY: as above.
        let hole = unsafe { libc::lseek(fd, data, libc::SEEK_HOLE) };
        if hole < 0 {
            return vec![(0, len)];
        }
        let (data, hole) = (data as u64, (hole as u64).min(len));
        if hole > data {
            found.push((data, hole - data));
        }
        at = hole.max(data + 1);
    }
    found
}

/// A file as the pool keeps it: its length, where its data is, then that
/// data, with its holes and its pages of zeros left out.
fn packed(seen: &SeenFile) -> Result<(AssetsPart, Vec<u8>), EngineError> {
    use std::os::unix::fs::FileExt;
    let reading = || format!("reading the assets {}", seen.file.display());
    let name: [u8; 64] = seen
        .assets
        .as_bytes()
        .try_into()
        .map_err(|_| EngineError::Invalid(format!("{:?} does not name assets", seen.assets)))?;
    let file = std::fs::File::open(&seen.file).map_err(io_error(reading()))?;
    let len = file.metadata().map_err(io_error(reading()))?.len();
    let mut data = Vec::new();
    let mut extents: Vec<(u64, u64)> = Vec::new();
    for (at, length) in self::extents(&file, len) {
        let mut read = vec![0; length as usize];
        file.read_exact_at(&mut read, at)
            .map_err(io_error(reading()))?;
        for (index, page) in read.chunks(BLOCK).enumerate() {
            if page.iter().all(|byte| *byte == 0) {
                continue;
            }
            let start = at + (index * BLOCK) as u64;
            match extents.last_mut() {
                Some((from, length)) if *from + *length == start => *length += page.len() as u64,
                _ => extents.push((start, page.len() as u64)),
            }
            data.extend_from_slice(page);
        }
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(PACKED);
    bytes.extend_from_slice(&len.to_le_bytes());
    bytes.extend_from_slice(&(extents.len() as u64).to_le_bytes());
    for (at, length) in &extents {
        bytes.extend_from_slice(&at.to_le_bytes());
        bytes.extend_from_slice(&length.to_le_bytes());
    }
    bytes.resize(bytes.len().next_multiple_of(BLOCK), 0);
    bytes.extend_from_slice(&data);
    bytes.resize(bytes.len().next_multiple_of(BLOCK), 0);
    let part = AssetsPart {
        name,
        len: bytes.len() as u64,
        crc: data_crc(&bytes),
    };
    Ok((part, bytes))
}

/// Writes `bytes` as `file` whole: aside, synced, then renamed over it.
fn write_whole(file: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let directory = file
        .parent()
        .ok_or_else(|| std::io::Error::other("no directory"))?;
    std::fs::create_dir_all(directory)?;
    let making = directory.join(format!(
        ".{}.{}",
        std::process::id(),
        tag(&file.display().to_string())
    ));
    let written = std::fs::write(&making, bytes)
        .and_then(|()| std::fs::File::open(&making)?.sync_all())
        .and_then(|()| std::fs::rename(&making, file));
    if written.is_err() {
        let _ = std::fs::remove_file(&making);
    }
    written
}

fn unpacked(
    bytes: &[u8],
    directory: &std::path::Path,
    file: &std::path::Path,
) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    let damaged = || std::io::Error::other("the assets kept in the pool are damaged");
    if file.exists() {
        return Ok(());
    }
    if bytes.get(..4) != Some(PACKED.as_slice()) {
        return Err(damaged());
    }
    let number = |at: usize| -> std::io::Result<u64> {
        Ok(u64::from_le_bytes(
            bytes
                .get(at..at + 8)
                .ok_or_else(damaged)?
                .try_into()
                .expect("eight bytes"),
        ))
    };
    let len = number(4)?;
    let count = usize::try_from(number(12)?).map_err(|_| damaged())?;
    let table = 20usize
        .checked_add(count.checked_mul(EXTENT).ok_or_else(damaged)?)
        .ok_or_else(damaged)?;
    std::fs::create_dir_all(directory)?;
    let making = directory.join(format!(
        ".{}.{}",
        std::process::id(),
        tag(&file.display().to_string())
    ));
    let out = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&making)?;
    let mut from = table.next_multiple_of(BLOCK);
    let written = (|| {
        for index in 0..count {
            let at = number(20 + index * EXTENT)?;
            let length = usize::try_from(number(28 + index * EXTENT)?).map_err(|_| damaged())?;
            let data = bytes.get(from..from + length).ok_or_else(damaged)?;
            if at + length as u64 > len {
                return Err(damaged());
            }
            out.write_all_at(data, at)?;
            from += length;
        }
        out.set_len(len)?;
        out.sync_all()
    })();
    match written {
        Ok(()) => std::fs::rename(&making, file),
        Err(error) => {
            let _ = std::fs::remove_file(&making);
            Err(error)
        }
    }
}
