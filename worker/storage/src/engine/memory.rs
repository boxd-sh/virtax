use std::collections::BTreeMap;
use std::fs;
use std::mem::DropGuard;
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::Instant;

use virtax_host_module::Pages;

use super::cluster::{AnyLayer, Asking, MemoryLayerName, PoolName, Segment, Told};
use super::engine::{Engine, InUse};
use super::format::{
    BLOCK, BLOCK_U64, MemoryHeader, MemoryIndex, PIECE, Saving, SavingPlace, SegmentKind, data_crc,
    tag,
};
use super::place::{PoolPlace, Stream, flush_all};
use super::store::escaped;
use super::{EngineError, PageSink, PageSource};

const IN_FLIGHT: usize = 16;
const BRING_IN_FLIGHT: u64 = 1024;
const BRING_WRITERS: usize = 4;

struct Gathering {
    data: Vec<u8>,
    missing: usize,
    failed: bool,
}
const FLUSH_EVERY: u64 = 64 << 20;
const SAVING_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// One save of a layer of memory, whose answer every order to save the same
/// layer meanwhile gets.
#[derive(Default)]
pub struct OneSave {
    answer: Mutex<Option<Result<(), String>>>,
    answered: Condvar,
}

impl OneSave {
    fn answer(&self, answer: Result<(), String>) {
        let mut held = self.answer.lock().unwrap_or_else(PoisonError::into_inner);
        held.get_or_insert(answer);
        drop(held);
        self.answered.notify_all();
    }

    fn wait(&self) -> Result<(), String> {
        let mut held = self.answer.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(answer) = held.as_ref() {
                return answer.clone();
            }
            held = self
                .answered
                .wait(held)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// What the pool holds of a layer of memory.
enum InThePool {
    Nothing(Vec<PoolPlace>),
    Whole,
    Begun(BTreeMap<u32, PoolPlace>, Vec<PoolPlace>),
}
const MAX_INDEX: u64 = 1 << 30;

struct Runs {
    pages: Vec<Pages>,
    starts: Vec<u64>,
    total: u64,
}

impl Runs {
    fn new(pages: Vec<Pages>) -> Self {
        let mut starts = Vec::with_capacity(pages.len());
        let mut total = 0;
        for run in &pages {
            starts.push(total);
            total += run.size.0;
        }
        Self {
            pages,
            starts,
            total,
        }
    }

    fn parts(&self, from: u64, len: u64) -> Vec<(u64, usize, usize)> {
        let mut parts = Vec::new();
        let end = from + len;
        let first = self
            .starts
            .partition_point(|start| *start <= from)
            .saturating_sub(1);
        for index in first..self.pages.len() {
            let start = self.starts[index];
            if start >= end {
                break;
            }
            let run_end = start + self.pages[index].size.0;
            let lo = from.max(start);
            let hi = end.min(run_end);
            if lo < hi {
                parts.push((
                    self.pages[index].from.0 + (lo - start),
                    (lo - from) as usize,
                    (hi - lo) as usize,
                ));
            }
        }
        parts
    }

    fn piece_len(&self, piece: u64) -> u64 {
        PIECE.min(self.total - piece * PIECE)
    }
}

fn check_pages(layer: &MemoryLayerName, pages: &[Pages]) -> Result<(), EngineError> {
    let mut sorted: Vec<&Pages> = pages.iter().collect();
    sorted.sort_by_key(|run| run.from.0);
    let mut end = 0;
    for run in sorted {
        if !run.from.0.is_multiple_of(BLOCK_U64)
            || !run.size.0.is_multiple_of(BLOCK_U64)
            || run.size.0 == 0
            || run.from.0 < end
        {
            return Err(EngineError::Invalid(format!(
                "layer of memory {layer} gives pages that are not whole, apart and in place: {} bytes at {}",
                run.size.0, run.from.0
            )));
        }
        end = run.from.0 + run.size.0;
    }
    Ok(())
}

impl Engine {
    fn saving_path(&self, layer: &MemoryLayerName) -> std::path::PathBuf {
        self.shared.memory_root.join(escaped(layer.as_str()))
    }

    fn working_on<'a>(
        &'a self,
        layer: &'a MemoryLayerName,
        work: InUse,
    ) -> Result<DropGuard<&'a MemoryLayerName, impl FnOnce(&'a MemoryLayerName) + 'a>, EngineError>
    {
        self.memory_work
            .lock()
            .map_err(|_| EngineError::Stopped)?
            .insert(layer.clone(), work);
        Ok(DropGuard::new(layer, |layer| {
            self.memory_work
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(layer);
        }))
    }

    pub(super) fn forget_memory(
        &self,
        layer: &MemoryLayerName,
    ) -> Result<Option<InUse>, EngineError> {
        let work = self.memory_work.lock().map_err(|_| EngineError::Stopped)?;
        if let Some(by) = work.get(layer) {
            return Ok(Some(*by));
        }
        let saving = self.saving_path(layer);
        for path in [saving.with_extension("new"), saving] {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(source) => {
                    return Err(EngineError::Io {
                        what: format!("removing {}", path.display()),
                        source,
                    });
                }
            }
        }
        Ok(None)
    }

    fn saving(&self, layer: &MemoryLayerName, sum: u32) -> Option<(u64, BTreeMap<u32, PoolPlace>)> {
        let record = fs::read(self.saving_path(layer)).ok()?;
        let saving = Saving::decode(&record).ok()?;
        if saving.tag != tag(layer.as_str()) || saving.pages != sum {
            return None;
        }
        let mut places = BTreeMap::new();
        for (ordinal, place) in saving.places.iter().enumerate() {
            let segment = Segment {
                on: PoolName::from(place.pool.as_str()),
                at: place.at,
                usage: super::cluster::Use::Free,
            };
            places.insert(
                u32::try_from(ordinal).ok()?,
                self.shared.pools.place(&segment).ok()?,
            );
        }
        Some((saving.done, places))
    }

    fn save_saving(
        &self,
        layer: &MemoryLayerName,
        sum: u32,
        done: u64,
        places: &BTreeMap<u32, PoolPlace>,
    ) -> Result<(), EngineError> {
        let record = Saving {
            tag: tag(layer.as_str()),
            pages: sum,
            done,
            places: places
                .values()
                .map(|place| SavingPlace {
                    pool: place.name.to_string(),
                    at: place.at,
                })
                .collect(),
        };
        let path = self.saving_path(layer);
        let temporary = path.with_extension("new");
        fs::write(&temporary, record.encode())
            .and_then(|()| fs::rename(&temporary, &path))
            .map_err(|source| EngineError::Io {
                what: format!("recording how far layer of memory {layer} is saved"),
                source,
            })
    }

    /// Saves `layer` into the pool once: a layer that is whole there already
    /// is not written again, and orders to save a layer that is being saved
    /// get that save's answer.
    pub fn save_memory(
        &self,
        layer: &MemoryLayerName,
        source: &dyn PageSource,
    ) -> Result<(), EngineError> {
        let (one, first) = {
            let mut saves = self.saves.lock().map_err(|_| EngineError::Stopped)?;
            match saves.get(layer) {
                Some(one) => (Arc::clone(one), false),
                None => {
                    let one = Arc::new(OneSave::default());
                    saves.insert(layer.clone(), Arc::clone(&one));
                    (one, true)
                }
            }
        };
        if !first {
            tracing::info!(%layer, "a layer of memory is being saved already; this order gets that save's answer");
            return one.wait().map_err(EngineError::Invalid);
        }
        let _answered = DropGuard::new((), |()| {
            self.saves
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(layer);
            one.answer(Err(format!("the save of {layer} stopped")));
        });
        let saved = self.save_memory_alone(layer, source);
        one.answer(saved.as_ref().map(|_| ()).map_err(ToString::to_string));
        saved
    }

    fn save_memory_alone(
        &self,
        layer: &MemoryLayerName,
        source: &dyn PageSource,
    ) -> Result<(), EngineError> {
        let _saving = self.working_on(layer, InUse::Saved)?;
        let begun = match self.in_the_pool(layer)? {
            InThePool::Whole => {
                tracing::info!(%layer, "a layer of memory is whole in the pool already; it is not saved again");
                self.shared
                    .tell(Told::Whole(AnyLayer::Memory(layer.clone())));
                return Ok(());
            }
            InThePool::Begun(places, strays) => (places, strays),
            InThePool::Nothing(strays) => (BTreeMap::new(), strays),
        };
        let (begun, mut strays) = begun;
        let mut tries = 0;
        loop {
            match self.save_memory_once(layer, source, &begun, &mut strays) {
                Err(EngineError::Pool(failure)) if tries < 3 => {
                    tracing::warn!(%layer, %failure, "saving a layer of memory failed; carrying on from what is safe");
                    tries += 1;
                }
                saved => return saved,
            }
        }
    }

    fn in_the_pool(&self, layer: &MemoryLayerName) -> Result<InThePool, EngineError> {
        let segments = match self.shared.cluster.layer(layer) {
            Ok(segments) => segments,
            Err(Asking::No(_)) => return Ok(InThePool::Nothing(Vec::new())),
            Err(Asking::Unanswered(why)) => return Err(EngineError::Unanswered(why)),
        };
        let found = self
            .shared
            .pools
            .find(&AnyLayer::Memory(layer.clone()), &segments)?;
        let strays = found.stray_places(&self.shared.pools)?;
        if !strays.is_empty() {
            tracing::warn!(%layer, places = ?strays, "places granted to the layer of memory hold no header of it; it writes them as its own");
        }
        let places = found.memory;
        if places.is_empty() {
            return Ok(InThePool::Nothing(strays));
        }
        Ok(match self.whole_index(layer, &places) {
            Ok(_) => InThePool::Whole,
            Err(EngineError::NotWhole(_)) => InThePool::Begun(places, strays),
            Err(error) => return Err(error),
        })
    }

    /// The index of `layer` in the pool, once it and every segment its data
    /// lies in are there.
    fn whole_index(
        &self,
        layer: &MemoryLayerName,
        places: &BTreeMap<u32, PoolPlace>,
    ) -> Result<(MemoryHeader, MemoryIndex), EngineError> {
        let any = AnyLayer::Memory(layer.clone());
        let layout = Stream {
            segment: self.shared.segment,
        };
        let not_whole = || EngineError::NotWhole(any.clone());
        if !places.contains_key(&0) {
            return Err(not_whole());
        }
        let mut head = vec![0; BLOCK];
        layout.read(places, 0, &mut head)?;
        let header = MemoryIndex::decode_header(&head).map_err(|_| not_whole())?;
        if header.tag != tag(layer.as_str()) {
            return Err(not_whole());
        }
        if header.index_bytes() + BLOCK_U64 > header.data_at || header.data_at > MAX_INDEX {
            return Err(not_whole());
        }
        let mut body = vec![0; (header.data_at - BLOCK_U64) as usize];
        layout
            .read(places, BLOCK_U64, &mut body)
            .map_err(|_| not_whole())?;
        let index = MemoryIndex::decode(&header, &body).map_err(|_| not_whole())?;
        let total = Runs::new(index.pages.clone()).total;
        let last = layout
            .spans(header.data_at, total)
            .last()
            .map(|span| span.0);
        if let Some(last) = last
            && (0..=last).any(|ordinal| !places.contains_key(&ordinal))
        {
            return Err(not_whole());
        }
        Ok((header, index))
    }

    fn save_memory_once(
        &self,
        layer: &MemoryLayerName,
        source: &dyn PageSource,
        begun: &BTreeMap<u32, PoolPlace>,
        strays: &mut Vec<PoolPlace>,
    ) -> Result<(), EngineError> {
        let started = Instant::now();
        let pages = source.pages();
        check_pages(layer, &pages)?;
        let sum = Saving::pages_sum(&pages);
        let runs = Runs::new(pages);
        let data_at = MemoryIndex::data_at(&runs.pages);
        let layout = Stream {
            segment: self.shared.segment,
        };
        let any = AnyLayer::Memory(layer.clone());
        let (mut done, mut places) = self
            .saving(layer, sum)
            .unwrap_or_else(|| (0, begun.clone()));
        done = done.min(runs.total) / PIECE * PIECE;
        for ordinal in 0..layout.segments_for(data_at + runs.total) {
            if let std::collections::btree_map::Entry::Vacant(vacant) = places.entry(ordinal) {
                let place = match strays.pop() {
                    Some(stray) => {
                        match self.shared.pools.retake(
                            stray.clone(),
                            SegmentKind::Memory,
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
                            .take(segment, SegmentKind::Memory, ordinal, &any)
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
                self.save_saving(layer, sum, done, &places)?;
            }
        }
        let pieces = runs.total.div_ceil(PIECE);
        let mut crcs = vec![0u32; pieces as usize];
        let resumed = done / PIECE;
        let pieces_held = &self.shared.pieces;
        let stopped = || self.shared.is_stopped();
        if resumed > 0 {
            let mut buffer = pieces_held
                .take(PIECE as usize, &stopped)
                .ok_or(EngineError::Stopped)?;
            let mut summed = Ok(());
            for piece in 0..resumed {
                let len = runs.piece_len(piece) as usize;
                summed = layout.read(&places, data_at + piece * PIECE, &mut buffer[..len]);
                if summed.is_err() {
                    break;
                }
                crcs[piece as usize] = data_crc(&buffer[..len]);
            }
            pieces_held.give(buffer);
            summed?;
        }
        let (sender, receiver) = mpsc::channel();
        let mut in_flight = 0usize;
        let mut since_flush = 0u64;
        let mut mark = self.shared.pools.mark();
        let saving = |saved: u64| Told::Saving {
            layer: layer.clone(),
            saved: saved.min(runs.total),
            of: runs.total,
        };
        self.shared.tell(saving(resumed * PIECE));
        let mut told_at = Instant::now();
        for piece in resumed..pieces {
            let len = runs.piece_len(piece);
            let mut data = pieces_held
                .take(len as usize, &stopped)
                .ok_or(EngineError::Stopped)?;
            let read =
                runs.parts(piece * PIECE, len)
                    .into_iter()
                    .try_for_each(|(from, offset, part)| {
                        source
                            .read(from, &mut data[offset..offset + part])
                            .map_err(|source| EngineError::Io {
                                what: format!(
                                    "reading {part} bytes at {from} of layer of memory {layer}"
                                ),
                                source,
                            })
                    });
            if let Err(error) = read {
                pieces_held.give(data);
                return Err(error);
            }
            crcs[piece as usize] = data_crc(&data);
            let data = bytes::Bytes::from(data);
            let mut offset = 0usize;
            let mut issued = Ok(());
            for (ordinal, within, span) in layout.spans(data_at + piece * PIECE, len) {
                let Some(place) = places.get(&ordinal) else {
                    issued = Err(EngineError::Invalid(format!(
                        "no segment {ordinal} for {any}"
                    )));
                    break;
                };
                let (sender, shared) = (sender.clone(), Arc::clone(&self.shared));
                place.pool.write_bytes_then(
                    place.at + within,
                    data.slice(offset..offset + span as usize),
                    Box::new(move |written| {
                        let _ = sender.send(written);
                        shared.pieces.nudge();
                    }),
                );
                offset += span as usize;
                in_flight += 1;
            }
            pieces_held.lend(data);
            issued?;
            while in_flight >= IN_FLIGHT {
                receiver.recv().map_err(|_| EngineError::Stopped)??;
                in_flight -= 1;
            }
            if told_at.elapsed() >= SAVING_EVERY {
                told_at = Instant::now();
                self.shared
                    .tell(saving((piece + 1).saturating_sub(in_flight as u64) * PIECE));
            }
            since_flush += len;
            if since_flush >= FLUSH_EVERY {
                while in_flight > 0 {
                    receiver.recv().map_err(|_| EngineError::Stopped)??;
                    in_flight -= 1;
                }
                flush_all(&places.values().collect::<Vec<_>>(), mark)?;
                mark = self.shared.pools.mark();
                since_flush = 0;
                self.save_saving(layer, sum, (piece + 1) * PIECE, &places)?;
            }
            if self.shared.is_stopped() {
                return Err(EngineError::Stopped);
            }
        }
        while in_flight > 0 {
            receiver.recv().map_err(|_| EngineError::Stopped)??;
            in_flight -= 1;
        }
        flush_all(&places.values().collect::<Vec<_>>(), mark)?;
        let mark = self.shared.pools.mark();
        let index = MemoryIndex {
            tag: tag(layer.as_str()),
            pages: runs.pages.clone(),
            crcs,
        };
        layout.write(&places, 0, &index.encode())?;
        flush_all(&places.values().collect::<Vec<_>>(), mark)?;
        if let Err(error) = fs::remove_file(self.saving_path(layer)) {
            tracing::warn!(%layer, %error, "the record of a saved layer of memory was not removed");
        }
        tracing::info!(
            %layer,
            bytes = runs.total,
            runs = runs.pages.len(),
            resumed_at = resumed * PIECE,
            took = ?started.elapsed(),
            "a layer of memory is whole in the pool"
        );
        self.shared.tell(Told::Whole(any));
        Ok(())
    }

    pub fn bring_memory(
        &self,
        layer: &MemoryLayerName,
        sink: &dyn PageSink,
    ) -> Result<(), EngineError> {
        let _bringing = self.working_on(layer, InUse::Brought)?;
        let started = Instant::now();
        let segments = self.shared.cluster.layer(layer)?;
        let any = AnyLayer::Memory(layer.clone());
        let found = self.shared.pools.find(&any, &segments)?;
        let places = found.memory;
        let layout = Stream {
            segment: self.shared.segment,
        };
        let (header, index) = self.whole_index(layer, &places)?;
        let runs = Runs::new(index.pages);
        let pieces = runs.total.div_ceil(PIECE);
        let crcs = &index.crcs;
        let runs = &runs;
        let places = &places;
        let any = &any;
        let shared = &self.shared;
        let stopped = || shared.is_stopped();
        let (arrived, pending) = mpsc::channel::<(u64, Result<Vec<u8>, EngineError>)>();
        let pending = Mutex::new(pending);
        let (done, finished) = mpsc::channel::<Result<(), EngineError>>();
        let failure = thread::scope(|scope| {
            for _ in 0..BRING_WRITERS {
                let done = done.clone();
                let pending = &pending;
                scope.spawn(move || {
                    loop {
                        let next = pending
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .recv();
                        let Ok((piece, outcome)) = next else {
                            return;
                        };
                        let written = outcome.and_then(|data| {
                            let handed = if data_crc(&data) == crcs[piece as usize] {
                                runs.parts(piece * PIECE, data.len() as u64)
                                    .into_iter()
                                    .try_for_each(|(from, offset, part)| {
                                        sink.write(from, &data[offset..offset + part]).map_err(
                                            |source| EngineError::Io {
                                                what: format!(
                                                    "handing in {part} bytes at {from} of {any}"
                                                ),
                                                source,
                                            },
                                        )
                                    })
                            } else {
                                Err(EngineError::Corrupt(
                                    any.clone(),
                                    format!("its piece {piece} does not match its checksum"),
                                ))
                            };
                            shared.pieces.give(data);
                            handed
                        });
                        if done.send(written).is_err() {
                            return;
                        }
                    }
                });
            }
            drop(done);
            let mut issued = 0u64;
            let mut landed = 0u64;
            let mut failure = None;
            loop {
                while failure.is_none() && issued < pieces && issued - landed < BRING_IN_FLIGHT {
                    let piece = issued;
                    let len = runs.piece_len(piece);
                    let spans = layout.spans(header.data_at + piece * PIECE, len);
                    if let [(ordinal, within, span)] = spans[..]
                        && let Some(place) = places.get(&ordinal)
                    {
                        let Some(into) = shared.pieces.take(span as usize, &stopped) else {
                            failure = Some(EngineError::Stopped);
                            break;
                        };
                        let (arrived, shared) = (arrived.clone(), Arc::clone(shared));
                        place.pool.read_into_then(
                            place.at + within,
                            into,
                            Box::new(move |read| {
                                if read.is_err() {
                                    shared.pieces.lost();
                                }
                                let _ = arrived.send((piece, read.map_err(EngineError::from)));
                            }),
                        );
                        issued += 1;
                        continue;
                    }
                    let Some(whole) = shared.pieces.take(len as usize, &stopped) else {
                        failure = Some(EngineError::Stopped);
                        break;
                    };
                    let gathering = Arc::new(Mutex::new(Gathering {
                        data: whole,
                        missing: spans.len(),
                        failed: false,
                    }));
                    let mut offset = 0usize;
                    for (ordinal, within, span) in spans {
                        let place = places.get(&ordinal).cloned();
                        let arrived = arrived.clone();
                        let gathering = Arc::clone(&gathering);
                        let at = offset;
                        let fail = |gathering: &Mutex<Gathering>, error: EngineError| {
                            let mut held = gathering.lock().unwrap_or_else(PoisonError::into_inner);
                            if held.failed {
                                return;
                            }
                            held.failed = true;
                            shared.pieces.give(std::mem::take(&mut held.data));
                            drop(held);
                            let _ = arrived.send((piece, Err(error)));
                        };
                        let Some(place) = place else {
                            fail(&gathering, EngineError::NotWhole(any.clone()));
                            continue;
                        };
                        let Some(into) = shared.pieces.take(span as usize, &stopped) else {
                            fail(&gathering, EngineError::Stopped);
                            continue;
                        };
                        let shared = Arc::clone(shared);
                        place.pool.read_into_then(
                            place.at + within,
                            into,
                            Box::new(move |read| {
                                let mut held =
                                    gathering.lock().unwrap_or_else(PoisonError::into_inner);
                                let outcome = match read {
                                    Ok(data) if held.failed => {
                                        shared.pieces.give(data);
                                        return;
                                    }
                                    Ok(data) => {
                                        held.data[at..at + data.len()].copy_from_slice(&data);
                                        shared.pieces.give(data);
                                        held.missing -= 1;
                                        if held.missing > 0 {
                                            return;
                                        }
                                        Ok(std::mem::take(&mut held.data))
                                    }
                                    Err(_) if held.failed => {
                                        shared.pieces.lost();
                                        return;
                                    }
                                    Err(failure) => {
                                        shared.pieces.lost();
                                        held.failed = true;
                                        shared.pieces.give(std::mem::take(&mut held.data));
                                        Err(failure.into())
                                    }
                                };
                                drop(held);
                                let _ = arrived.send((piece, outcome));
                            }),
                        );
                        offset += span as usize;
                    }
                    issued += 1;
                }
                if landed == issued {
                    break;
                }
                match finished.recv() {
                    Ok(Ok(())) => landed += 1,
                    Ok(Err(error)) => {
                        landed += 1;
                        failure.get_or_insert(error);
                    }
                    Err(_) => {
                        failure.get_or_insert(EngineError::Stopped);
                        break;
                    }
                }
            }
            drop(arrived);
            failure
        });
        if let Some(failure) = failure {
            return Err(failure);
        }
        sink.finish().map_err(|source| EngineError::Io {
            what: format!("finishing layer of memory {layer}"),
            source,
        })?;
        tracing::info!(%layer, bytes = runs.total, took = ?started.elapsed(), "a layer of memory was brought from the pool");
        Ok(())
    }
}
