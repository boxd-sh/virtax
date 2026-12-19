//! A pool volume that is a bucket of an S3-compatible object store. Its
//! places are the cluster's segments, as on any pool volume; each segment is
//! kept as pieces of [`Settings::piece`] bytes, one object each. A piece is
//! only ever written whole: what the engine writes is merged into the piece
//! it falls in, here, and the piece is put when it is full or when the
//! engine flushes. The one piece a live layer's log is still filling, its
//! tail, is put again each time it grows, on the condition that it is still
//! the writing this worker made last.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

#[cfg(test)]
use crate::memory::MemoryObjects;
use crate::objects::{Condition, ETag, Failure, Objects, Read, Tried};
#[cfg(test)]
use crate::probe::{Probed, probe};

/// What a bucket pool volume did not do.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct BucketError(pub String);

/// How a bucket pool volume is laid out and how long it waits.
#[derive(Debug, Clone)]
pub struct Settings {
    /// Where in the bucket this pool volume's objects are.
    pub prefix: String,
    /// How much of the bucket the cluster hands out as this volume.
    pub size: u64,
    /// The cluster's segment, which pieces divide.
    pub segment: u64,
    /// One object's bytes.
    pub piece: u64,
    /// How long one request may take, its client's own retries within it.
    pub request: Duration,
    /// How long the volume goes on asking before what it was asked fails:
    /// as long as a pool volume's paths may take to change.
    pub patience: Duration,
    /// Whether the store keeps conditional writes, as its probe found.
    pub conditional: bool,
    /// How many tails this worker keeps once they are in the bucket, so
    /// that the next writing of each needs no read of it.
    pub tails_kept: usize,
    /// How many bytes of writes a save keeps on their way to the bucket, and
    /// writes between its flushes.
    pub writes_in_flight: u64,
}

/// One object's bytes, unless a pool volume says otherwise.
pub const PIECE: u64 = 4 << 20;
const REQUEST: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(150);
const TAILS_KEPT: usize = 64;
/// A save's writes on their way: 64 puts of 4 MiB.
pub const WRITES_IN_FLIGHT: u64 = 256 << 20;
const AGAIN_AFTER: Duration = Duration::from_secs(1);

impl Settings {
    pub fn new(prefix: impl Into<String>, size: u64, segment: u64) -> Self {
        Self {
            prefix: prefix.into(),
            size,
            segment,
            piece: PIECE,
            request: REQUEST,
            patience: PATIENCE,
            conditional: true,
            tails_kept: TAILS_KEPT,
            writes_in_flight: WRITES_IN_FLIGHT,
        }
    }
}

/// A piece this worker writes: its bytes as far as written, and what the
/// bucket last took of it.
struct Piece {
    data: Vec<u8>,
    len: usize,
    etag: Option<ETag>,
    /// How many of its bytes the bucket has, as of `etag`.
    put_len: usize,
    /// The lowest byte written since its last put began.
    changed_from: usize,
    /// Its next put is of the whole piece, not an append.
    whole_next: bool,
    /// Written since its last put began.
    dirty: bool,
    putting: bool,
    /// The piece's bytes handed to its put as they were, with no copy, while
    /// `data` is empty: a full piece put whole.
    sent: Option<bytes::Bytes>,
    /// Writes that filled the piece, answered when its next put is.
    waiting: Vec<Answered>,
    /// Those answered when the put under way is.
    answering: Vec<Answered>,
}

/// A write's answer, for one of the pieces it wrote.
type Answered = Box<dyn FnOnce(Result<(), BucketError>) + Send>;

impl Piece {
    /// The piece's bytes, wherever they are.
    fn bytes(&self) -> &[u8] {
        match &self.sent {
            Some(sent) if self.data.is_empty() => sent,
            _ => &self.data,
        }
    }

    /// Its bytes as its own again, to be written into: a copy of what was
    /// handed to a put, once.
    fn own(&mut self) {
        if let Some(sent) = self.sent.take()
            && self.data.is_empty()
        {
            self.data = sent.to_vec();
        }
    }
}

/// Answers a write once each of its pieces has: the first failure, or done.
struct Joined {
    left: std::sync::atomic::AtomicUsize,
    failed: Mutex<Option<BucketError>>,
    done: Mutex<Option<WriteThen>>,
}

pub type WriteThen = Box<dyn FnOnce(Result<(), BucketError>) + Send>;

impl Joined {
    fn new(done: WriteThen) -> Arc<Self> {
        Arc::new(Self {
            left: std::sync::atomic::AtomicUsize::new(1),
            failed: Mutex::new(None),
            done: Mutex::new(Some(done)),
        })
    }

    fn part(self: &Arc<Self>) -> Answered {
        self.left.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let joined = Arc::clone(self);
        Box::new(move |answered| joined.answer(answered))
    }

    fn answer(&self, answered: Result<(), BucketError>) {
        if let Err(error) = answered {
            self.failed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_or_insert(error);
        }
        if self.left.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            let done = self
                .done
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let failed = self
                .failed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(done) = done {
                done(failed.map_or(Ok(()), Err));
            }
        }
    }
}

#[derive(Default)]
struct State {
    pieces: HashMap<u64, Piece>,
    /// The tails in the bucket that are kept, oldest first.
    kept: VecDeque<u64>,
    putting: usize,
    /// Why a put failed since the last flush; that flush fails, once.
    failed: Option<String>,
    /// Why a put was refused on its condition: another worker wrote the
    /// tail, and nothing more of it is written here.
    fenced: Option<String>,
    /// Pieces of segments granted to this worker and not written yet: empty,
    /// whatever the bucket may still hold of them, so a first write into one
    /// reads nothing from the bucket.
    fresh: std::collections::HashSet<u64>,
    /// The segments written to since this worker last gave them back, or
    /// since it began: one of them is never deleted.
    written: std::collections::HashSet<u64>,
    /// Pieces being deleted: none of them is put until the delete is done,
    /// and a write into one takes it as empty.
    deleting: std::collections::HashSet<u64>,
}

struct Inner {
    objects: Arc<dyn Objects>,
    /// Run once between a write's holding of a piece and its taking of it,
    /// for a test that lets the piece go there.
    #[cfg(test)]
    between: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// The store's answers that failed, by kind, as `objects` counts them.
    failed: Arc<crate::counted::Failed>,
    settings: Settings,
    state: Mutex<State>,
    changed: Condvar,
}

/// A put to begin once the state's lock is let go: the whole piece, or the
/// bytes past what the bucket has, appended at `offset`.
#[derive(Clone)]
struct Put {
    id: u64,
    data: bytes::Bytes,
    condition: Condition,
    append: Option<u64>,
    /// An answer to it was lost (late, or the store out of reach): the
    /// store may have taken it, so it is asked again as such, and a refused
    /// condition is settled by reading back before it fences the pool.
    maybe_taken: bool,
}

#[derive(Clone)]
pub struct BucketPool {
    inner: Arc<Inner>,
}

/// The smallest write the engine makes, and so the smallest append: a tail
/// grows by whole blocks, and one grown by less is written whole.
const BLOCK: u32 = 4096;

/// The most parts an object may be made of by appends (S3 Express One Zone):
/// a piece of 4 MiB grown a block at a time takes 1,024.
const MOST_APPENDS: u64 = 10_000;

pub type ReadDone = Box<dyn FnOnce(Result<Vec<u8>, BucketError>) + Send>;

impl BucketPool {
    pub fn new(objects: Arc<dyn Objects>, settings: Settings) -> Self {
        assert!(
            settings.piece > 0 && settings.segment.is_multiple_of(settings.piece),
            "a piece divides a segment"
        );
        assert!(
            settings.piece / u64::from(BLOCK) <= MOST_APPENDS,
            "a piece grown by appends of a block at least never meets the store's {MOST_APPENDS} parts"
        );
        let failed = Arc::default();
        Self {
            inner: Arc::new(Inner {
                #[cfg(test)]
                between: Mutex::new(None),
                objects: Arc::new(crate::counted::Counted {
                    objects,
                    failed: Arc::clone(&failed),
                }),
                failed,
                settings,
                state: Mutex::default(),
                changed: Condvar::new(),
            }),
        }
    }

    pub fn size(&self) -> u64 {
        self.inner.settings.size
    }

    pub fn block(&self) -> u32 {
        BLOCK
    }

    /// What this pool volume asked of its store: the client's traffic, where
    /// the store has a client, and the answers that failed, by kind.
    pub fn counts(&self) -> crate::counted::Counts {
        crate::counted::Counts {
            traffic: self.inner.objects.traffic(),
            failed: self.inner.failed.failures(),
        }
    }

    /// The object that holds piece `id`: its segment, and its place in it.
    pub fn key(&self, id: u64) -> String {
        self.inner.key(id)
    }

    /// Lets go of the pieces of `[at, at + len)`, a segment given back:
    /// forgets what it holds of them; not yet (false) while a put of one is
    /// still on its way, which could land after another worker writes there. The pieces stay in
    /// the bucket, as a pool volume's bytes stay until written over: a
    /// follower that has not learned of the give-back still reads them as
    /// they were. They are deleted only once no one can read them, as
    /// ordered ([`BucketPool::delete`]).
    pub fn give_back(&self, at: u64, len: u64) -> Result<bool, BucketError> {
        let piece = self.inner.settings.piece;
        let ids: Vec<u64> = (at / piece..(at + len).div_ceil(piece)).collect();
        let mut unanswered: Vec<Answered> = Vec::new();
        {
            let mut state = self.inner.lock();
            // A put of it still on its way could land after another worker
            // writes there: not yet; it is given back once the put is in.
            if ids
                .iter()
                .any(|id| state.pieces.get(id).is_some_and(|piece| piece.putting))
            {
                return Ok(false);
            }
            for id in &ids {
                if let Some(piece) = state.pieces.remove(id) {
                    unanswered.extend(piece.waiting.into_iter().chain(piece.answering));
                }
            }
            state.kept.retain(|kept| !ids.contains(kept));
            for id in &ids {
                state.fresh.remove(id);
            }
            let segment = self.inner.settings.segment;
            for index in at / segment..(at + len).div_ceil(segment) {
                state.written.remove(&index);
            }
        }
        for answered in unanswered {
            answered(Err(BucketError(String::from(
                "the segment was given back before its write reached the bucket",
            ))));
        }
        Ok(true)
    }

    /// Deletes the pieces of `[at, at + len)`, a segment this worker gave
    /// back and no worker reads any more, asking again within the volume's
    /// patience: not at all (false) when it has been written to here since
    /// it was given back, as it is someone's again. A write into it while the
    /// delete is on its way takes it as empty, and its puts wait for the
    /// delete to be done. Says the pieces the bucket did not delete.
    pub fn delete(&self, at: u64, len: u64) -> Result<bool, BucketError> {
        let (piece, segment) = (self.inner.settings.piece, self.inner.settings.segment);
        let ids: Vec<u64> = (at / piece..(at + len).div_ceil(piece)).collect();
        {
            let mut state = self.inner.lock();
            let written = (at / segment..(at + len).div_ceil(segment))
                .any(|index| state.written.contains(&index));
            if written
                || ids
                    .iter()
                    .any(|id| state.pieces.contains_key(id) || state.deleting.contains(id))
            {
                return Ok(false);
            }
            state.deleting.extend(ids.iter().copied());
        }
        let failed = Inner::delete_pieces(&self.inner, &ids);
        // A delete cut and asked again may land after its last answer: the
        // writes waiting for the segment go on only once none can.
        self.inner.settled(&ids);
        let puts: Vec<Put> = {
            let mut state = self.inner.lock();
            for id in &ids {
                state.deleting.remove(id);
            }
            // Writes that filled a piece while it was being deleted wait for
            // its put, which nothing else begins before a flush.
            let waiting: Vec<u64> = ids
                .iter()
                .copied()
                .filter(|id| {
                    state
                        .pieces
                        .get(id)
                        .is_some_and(|piece| !piece.waiting.is_empty() && !piece.putting)
                })
                .collect();
            let puts = waiting
                .into_iter()
                .filter_map(|id| self.inner.begin(&mut state, id))
                .collect();
            self.inner.changed.notify_all();
            puts
        };
        for put in puts {
            Inner::issue(&self.inner, put, Instant::now());
        }
        match failed.as_slice() {
            [] => Ok(true),
            [(id, failure), ..] => Err(BucketError(format!(
                "the bucket did not delete {} of {} pieces of a segment given back, {} first: {failure}",
                failed.len(),
                ids.len(),
                self.inner.key(*id)
            ))),
        }
    }

    /// Lets go of what it keeps of `[at, at + len)`: the copies of pieces
    /// whose writing the bucket has (clean), and the fresh mark of pieces not
    /// written yet, as another worker writes them from now on. A piece with
    /// writes the bucket lacks is kept: let go of, they would be lost.
    pub fn forget(&self, at: u64, len: u64) {
        let piece = self.inner.settings.piece;
        let ids: Vec<u64> = (at / piece..(at + len).div_ceil(piece)).collect();
        let mut state = self.inner.lock();
        for id in &ids {
            if state
                .pieces
                .get(id)
                .is_some_and(|piece| !piece.dirty && !piece.putting && piece.waiting.is_empty())
            {
                state.pieces.remove(id);
            }
            state.fresh.remove(id);
        }
        state.kept.retain(|kept| !ids.contains(kept));
    }

    /// Takes `[at, at + len)`, a segment just granted to this worker, as
    /// empty: what the bucket still holds of it, and any copy this worker
    /// still holds of its life before, is no one's and is written over, so
    /// its first writes read nothing of it first. A piece with writes the
    /// bucket lacks is kept (none can be: a segment is given back only once
    /// its writes have landed).
    pub fn fresh(&self, at: u64, len: u64) {
        let piece = self.inner.settings.piece;
        let ids: Vec<u64> = (at / piece..(at + len).div_ceil(piece)).collect();
        let mut state = self.inner.lock();
        for id in &ids {
            let unsettled = state
                .pieces
                .get(id)
                .is_some_and(|piece| piece.dirty || piece.putting || !piece.waiting.is_empty());
            if unsettled {
                continue;
            }
            state.pieces.remove(id);
            state.fresh.insert(*id);
        }
        state.kept.retain(|kept| !ids.contains(kept));
    }

    pub fn write(&self, at: u64, data: &[u8]) -> Result<(), BucketError> {
        let (sent, came) = std::sync::mpsc::channel();
        self.write_then(
            at,
            data,
            Box::new(move |written| {
                let _ = sent.send(written);
            }),
        );
        came.recv()
            .map_err(|_| BucketError(String::from("the write was never answered")))?
    }

    /// How many bytes of writes a save keeps on their way, and writes between
    /// its flushes.
    pub fn writes_in_flight(&self) -> u64 {
        self.inner.settings.writes_in_flight
    }

    /// Writes `data` at `at` and answers `done`: a write that fills a piece
    /// once that piece's put is answered, so that what a caller keeps on its
    /// way is what the bucket has not taken yet; a write into a piece not
    /// full yet at once, as only a flush puts it.
    pub fn write_then(&self, at: u64, data: &[u8], done: WriteThen) {
        let joined = Joined::new(done);
        let written = self.write_joined(at, data, &joined);
        joined.answer(written);
    }

    fn write_joined(&self, at: u64, data: &[u8], joined: &Arc<Joined>) -> Result<(), BucketError> {
        let spans = self.inner.spans(at, data.len());
        {
            // Written to: never deleted from here on. A piece being deleted
            // holds no one's bytes, so its first write reads nothing of it.
            let pieces = self.inner.settings.segment / self.inner.settings.piece;
            let mut state = self.inner.lock();
            for (id, ..) in &spans {
                state.written.insert(id / pieces);
                if state.deleting.contains(id) && !state.pieces.contains_key(id) {
                    state.fresh.insert(*id);
                }
            }
        }
        let mut puts = Vec::new();
        for (id, within, from, len) in spans {
            // Held, then taken under the lock it is written under: a piece let
            // go of between the two (put whole and clean, a kept tail let go,
            // forgotten) is held again.
            let mut state = loop {
                let fresh = self
                    .inner
                    .ensure(id, within == 0 && len == self.inner.piece())?;
                #[cfg(test)]
                self.inner.after_ensure();
                let mut state = self.inner.lock();
                if state.pieces.contains_key(&id) || state.fenced.is_some() {
                    break state;
                }
                // Held as empty, it is empty still: never read from the bucket.
                if fresh {
                    state.fresh.insert(id);
                }
            };
            if let Some(why) = &state.fenced {
                return Err(BucketError(why.clone()));
            }
            let whole = self.inner.piece();
            let piece = state.pieces.get_mut(&id).expect("ensured");
            piece.own();
            piece.data[within..within + len].copy_from_slice(&data[from..from + len]);
            piece.len = piece.len.max(within + len);
            piece.changed_from = piece.changed_from.min(within);
            piece.dirty = true;
            let full = piece.len == whole;
            if full {
                piece.waiting.push(joined.part());
            }
            state.kept.retain(|kept| *kept != id);
            if full && let Some(put) = self.inner.begin(&mut state, id) {
                puts.push(put);
            }
        }
        for put in puts {
            Inner::issue(&self.inner, put, Instant::now());
        }
        Ok(())
    }

    pub fn write_zeroes(&self, at: u64, len: u64) -> Result<(), BucketError> {
        let mut done = 0u64;
        while done < len {
            let step = (len - done).min(self.inner.settings.piece);
            let zeroes = vec![0u8; usize::try_from(step).expect("a piece fits")];
            self.write(at + done, &zeroes)?;
            done += step;
        }
        Ok(())
    }

    /// Makes every write before it safe: each piece written since its last
    /// put is put, and the flush waits for every put to be answered.
    pub fn flush(&self) -> Result<(), BucketError> {
        let until = Instant::now() + self.inner.settings.patience * 2;
        loop {
            let puts = {
                let mut state = self.inner.lock();
                if let Some(why) = &state.fenced {
                    return Err(BucketError(why.clone()));
                }
                if let Some(why) = state.failed.take() {
                    return Err(BucketError(why));
                }
                let ids: Vec<u64> = state
                    .pieces
                    .iter()
                    .filter(|(_, piece)| piece.dirty && !piece.putting)
                    .map(|(id, _)| *id)
                    .collect();
                if ids.is_empty() && state.putting == 0 {
                    return Ok(());
                }
                let puts: Vec<Put> = ids
                    .into_iter()
                    .filter_map(|id| self.inner.begin(&mut state, id))
                    .collect();
                if puts.is_empty() {
                    let (state, _) = self
                        .inner
                        .changed
                        .wait_timeout(state, Duration::from_millis(100))
                        .unwrap_or_else(PoisonError::into_inner);
                    drop(state);
                }
                puts
            };
            for put in puts {
                Inner::issue(&self.inner, put, Instant::now());
            }
            if Instant::now() > until {
                return Err(BucketError(String::from(
                    "the bucket did not take what was written in time",
                )));
            }
        }
    }

    pub fn read(&self, at: u64, into: &mut [u8]) -> Result<(), BucketError> {
        let (sent, came) = mpsc::channel();
        self.read_into_then(
            at,
            vec![0; into.len()],
            Box::new(move |read| {
                let _ = sent.send(read);
            }),
        );
        let read = came
            .recv()
            .map_err(|_| BucketError(String::from("the read was never answered")))??;
        into.copy_from_slice(&read);
        Ok(())
    }

    pub fn read_then(&self, at: u64, len: usize, done: ReadDone) {
        self.read_into_then(at, vec![0; len], done);
    }

    /// Reads `into.len()` bytes at `at` into `into`. A read within one piece
    /// goes into `into` itself; one across pieces reads each and joins them.
    pub fn read_into_then(&self, at: u64, mut into: Vec<u8>, done: ReadDone) {
        // What this worker has written and the bucket does not have yet is
        // read from what it holds. A piece the bucket has its writing of is
        // read from the bucket, even one this worker keeps: another worker
        // may have written it since (the layer moved away and back).
        let asked: Vec<(u64, usize, usize, usize)> = {
            let state = self.inner.lock();
            self.inner
                .spans(at, into.len())
                .into_iter()
                .filter(|(id, within, from, len)| match state.pieces.get(id) {
                    Some(piece) if piece.dirty || piece.putting => {
                        into[*from..*from + *len]
                            .copy_from_slice(&piece.bytes()[*within..*within + *len]);
                        false
                    }
                    _ => true,
                })
                .collect()
        };
        match asked.as_slice() {
            [] => done(Ok(into)),
            [(id, within, 0, len)] if *len == into.len() => {
                Inner::fetch(&self.inner, *id, *within as u64, into, Instant::now(), done);
            }
            _ => {
                let total = asked.len();
                let joined = Arc::new(Mutex::new((into, 0usize, None::<BucketError>, Some(done))));
                for (id, within, from, len) in asked {
                    let joined = Arc::clone(&joined);
                    Inner::fetch(
                        &self.inner,
                        id,
                        within as u64,
                        vec![0; len],
                        Instant::now(),
                        Box::new(move |read| {
                            let mut joined = joined.lock().unwrap_or_else(PoisonError::into_inner);
                            match read {
                                Ok(bytes) => joined.0[from..from + len].copy_from_slice(&bytes),
                                Err(error) => joined.2 = Some(error),
                            }
                            joined.1 += 1;
                            if joined.1 == total
                                && let Some(done) = joined.3.take()
                            {
                                let into = std::mem::take(&mut joined.0);
                                let failed = joined.2.take();
                                drop(joined);
                                done(match failed {
                                    Some(error) => Err(error),
                                    None => Ok(into),
                                });
                            }
                        }),
                    );
                }
            }
        }
    }
}

impl Inner {
    #[cfg(test)]
    fn after_ensure(&self) {
        let between = self
            .between
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(between) = between {
            between();
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn piece(&self) -> usize {
        usize::try_from(self.settings.piece).expect("a piece fits in memory")
    }

    fn key(&self, id: u64) -> String {
        let pieces = self.settings.segment / self.settings.piece;
        format!(
            "{}/{:08x}/{:02x}",
            self.settings.prefix,
            id / pieces,
            id % pieces
        )
    }

    /// The pieces `[at, at + len)` falls in: each piece's id, where in it,
    /// where in the caller's bytes, and how many.
    fn spans(&self, at: u64, len: usize) -> Vec<(u64, usize, usize, usize)> {
        let piece = self.settings.piece;
        let mut spans = Vec::new();
        let mut done = 0usize;
        while done < len {
            let place = at + done as u64;
            let within = place % piece;
            let step =
                usize::try_from((piece - within).min((len - done) as u64)).expect("a span fits");
            spans.push((
                place / piece,
                usize::try_from(within).expect("a piece fits"),
                done,
                step,
            ));
            done += step;
        }
        spans
    }

    /// Has piece `id` held here, read from the bucket first unless it is
    /// to be written whole.
    /// Piece `id`'s length and tag in the bucket, asked again within the
    /// volume's patience: none when there is no such object.
    fn head(&self, id: u64) -> Result<Option<(u64, Option<ETag>)>, BucketError> {
        let key = self.key(id);
        let first = Instant::now();
        loop {
            let (sent, came) = mpsc::channel();
            self.objects.head(
                &key,
                Instant::now() + self.settings.request,
                Box::new(move |head| {
                    let _ = sent.send(head);
                }),
            );
            match came.recv().unwrap_or(Err(Failure::Late)) {
                Ok(head) => return Ok(head),
                Err(Failure::Late | Failure::Throttled | Failure::Gone(_))
                    if first.elapsed() < self.settings.patience =>
                {
                    std::thread::sleep(AGAIN_AFTER);
                }
                Err(failure) => {
                    return Err(BucketError(format!(
                        "the bucket did not say what {key} is: {failure}"
                    )));
                }
            }
        }
    }

    /// Piece `id`'s bytes in the bucket and the tag of the writing they are
    /// of: the tag by a HEAD, then the bytes by a GET on it, so that a put on
    /// the tag writes over exactly what was read. Where the object changed
    /// between the two it is asked again, a few times.
    fn filled(self: &Arc<Self>, id: u64) -> Result<(Vec<u8>, usize, Option<ETag>), BucketError> {
        for _ in 0..FILL_ROUNDS {
            let etag = match self.head(id)? {
                None => return Ok((vec![0; self.piece()], 0, None)),
                Some((_, etag)) => etag,
            };
            let (sent, came) = mpsc::channel();
            Inner::fetch_on(
                self,
                id,
                etag.clone(),
                Instant::now(),
                Box::new(move |read| {
                    let _ = sent.send(read);
                }),
            );
            match came
                .recv()
                .map_err(|_| BucketError(String::from("the read was never answered")))??
            {
                Some((data, len)) => return Ok((data, len, etag)),
                None => continue,
            }
        }
        Err(BucketError(format!(
            "{} was written again under each of {FILL_ROUNDS} reads of it",
            self.key(id)
        )))
    }

    /// Answers whether it was held as empty, a fresh piece.
    fn ensure(self: &Arc<Self>, id: u64, whole: bool) -> Result<bool, BucketError> {
        let fresh = {
            let mut state = self.lock();
            if state.pieces.contains_key(&id) {
                return Ok(false);
            }
            state.fresh.remove(&id)
        };
        let (data, len, etag) = match whole || fresh {
            true => (vec![0; self.piece()], 0, None),
            false => self.filled(id)?,
        };
        // What the bucket has of it, and as which writing: its first put is
        // on that writing, and goes on from its end where the store appends.
        let put_len = if etag.is_some() { len } else { 0 };
        self.lock().pieces.entry(id).or_insert(Piece {
            data,
            len,
            etag,
            put_len,
            changed_from: usize::MAX,
            whole_next: false,
            dirty: false,
            putting: false,
            sent: None,
            waiting: Vec::new(),
            answering: Vec::new(),
        });
        Ok(fresh)
    }

    /// Begins the put of piece `id`, unless one is under way.
    fn begin(&self, state: &mut State, id: u64) -> Option<Put> {
        // Put once its delete is done, which begins it then.
        if state.deleting.contains(&id) {
            return None;
        }
        let piece = state.pieces.get_mut(&id)?;
        if piece.putting {
            return None;
        }
        piece.putting = true;
        piece.dirty = false;
        let condition = match (&piece.etag, self.settings.conditional) {
            (Some(etag), true) => Condition::IfMatch(etag.clone()),
            _ => Condition::Always,
        };
        // Appended where the store appends and keeps the tail's condition, the
        // bucket's copy is known by its tag, and nothing below its end was
        // written since: a tail grown is written by its new bytes alone.
        let appended = self.objects.appends()
            && matches!(condition, Condition::IfMatch(_))
            && !piece.whole_next
            && piece.put_len > 0
            && piece.changed_from >= piece.put_len
            && piece.len - piece.put_len >= BLOCK as usize;
        let (from, append) = match appended {
            true => (piece.put_len, Some(piece.put_len as u64)),
            false => (0, None),
        };
        piece.changed_from = usize::MAX;
        piece.whole_next = false;
        let waiting = std::mem::take(&mut piece.waiting);
        piece.answering.extend(waiting);
        let whole = self.piece();
        let data = match (from, piece.len == whole && piece.data.len() == whole) {
            // A full piece put whole: its buffer is the put's body as it is,
            // and kept for reads until the piece is let go.
            (0, true) => {
                let body = bytes::Bytes::from(std::mem::take(&mut piece.data));
                piece.sent = Some(body.clone());
                body
            }
            _ => {
                piece.own();
                bytes::Bytes::copy_from_slice(&piece.data[from..piece.len])
            }
        };
        state.putting += 1;
        Some(Put {
            id,
            data,
            condition,
            append,
            maybe_taken: false,
        })
    }

    fn issue(inner: &Arc<Self>, put: Put, first: Instant) {
        let key = inner.key(put.id);
        let by = Instant::now() + inner.settings.request;
        let again = Arc::clone(inner);
        let answered = put.clone();
        let done: crate::objects::WriteAnswer =
            Box::new(move |written| again.put(answered, first, written));
        // Asked again after an answer was lost: a refused condition may be its
        // own earlier try, which the store settles by reading back.
        let tried = match put.maybe_taken {
            true => Tried::Again,
            false => Tried::First,
        };
        match put.append {
            Some(offset) => {
                inner
                    .objects
                    .append(&key, offset, put.data, put.condition, tried, by, done)
            }
            None => inner
                .objects
                .write(&key, put.data, put.condition, tried, by, done),
        }
    }

    fn put(self: Arc<Self>, mut put: Put, first: Instant, written: Result<ETag, Failure>) {
        let retry = matches!(
            written,
            Err(Failure::Late | Failure::Throttled | Failure::Gone(_))
                if first.elapsed() < self.settings.patience
        );
        if retry {
            put.maybe_taken |= matches!(written, Err(Failure::Late | Failure::Gone(_)));
            let inner = Arc::clone(&self);
            std::thread::spawn(move || {
                std::thread::sleep(AGAIN_AFTER);
                Inner::issue(&inner, put, first);
            });
            return;
        }
        let mut state = self.lock();
        state.putting -= 1;
        let key = self.key(put.id);
        let tails_kept = self.settings.tails_kept;
        let Some(piece) = state.pieces.get_mut(&put.id) else {
            self.changed.notify_all();
            return;
        };
        piece.putting = false;
        let (clean, refusal) = match written {
            Ok(etag) => {
                piece.etag = Some(etag);
                piece.put_len = put.append.map_or(0, |offset| offset as usize) + put.data.len();
                (!piece.dirty, None)
            }
            // An append the store would not take (too many parts, or no
            // appends after all): the whole piece is put next, at once.
            Err(Failure::Denied(_)) if put.append.is_some() => {
                piece.dirty = true;
                piece.whole_next = true;
                piece.changed_from = 0;
                (false, None)
            }
            Err(Failure::Refused) => {
                piece.dirty = true;
                (
                    false,
                    Some((
                        true,
                        format!(
                            "the bucket refused to write {key} again: another worker wrote it since this one did, so this one writes no more of it"
                        ),
                    )),
                )
            }
            Err(failure) => {
                piece.dirty = true;
                piece.whole_next = true;
                (
                    false,
                    Some((false, format!("the bucket did not take {key}: {failure}"))),
                )
            }
        };
        let full = piece.len == self.piece();
        let answers = std::mem::take(&mut piece.answering);
        // Taken: its writes are answered done. Refused or failed: with why.
        // An append the store would not take: they wait for the whole
        // piece's put.
        let answer = match (&refusal, piece.whole_next && !clean) {
            (Some((_, why)), _) => Some(Err(BucketError(why.clone()))),
            (None, true) => None,
            (None, false) => Some(Ok(())),
        };
        let answers = match answer {
            // Fenced: the writes waiting for the piece's next put get the
            // same answer, as no put of it comes.
            Some(Err(why)) if matches!(refusal, Some((true, _))) => {
                let mut answers = answers;
                answers.append(&mut piece.waiting);
                Some((answers, Err(why)))
            }
            Some(answer) => Some((answers, answer)),
            None => {
                piece.waiting.extend(answers);
                None
            }
        };
        match refusal {
            Some((true, why)) => state.fenced = Some(why),
            Some((false, why)) => state.failed = Some(why),
            None => {}
        }
        if clean {
            match full {
                true => {
                    state.pieces.remove(&put.id);
                }
                false => {
                    state.kept.push_back(put.id);
                    while state.kept.len() > tails_kept {
                        let Some(oldest) = state.kept.pop_front() else {
                            break;
                        };
                        if state
                            .pieces
                            .get(&oldest)
                            .is_some_and(|piece| !piece.dirty && !piece.putting)
                        {
                            state.pieces.remove(&oldest);
                        }
                    }
                }
            }
        }
        // Writes that filled the piece again while this put was on its way
        // wait for the next: it begins now, as nothing else would begin it
        // before a flush, which may itself wait for them.
        let next = match state.fenced.is_none()
            && state
                .pieces
                .get(&put.id)
                .is_some_and(|piece| !piece.waiting.is_empty() && !piece.putting)
        {
            true => self.begin(&mut state, put.id),
            false => None,
        };
        self.changed.notify_all();
        drop(state);
        if let Some((answers, answer)) = answers {
            for answered in answers {
                answered(answer.clone());
            }
        }
        if let Some(next) = next {
            Inner::issue(&self, next, Instant::now());
        }
    }

    /// Reads part of piece `id` from the bucket into `into`, asking again
    /// within the volume's patience; what the object does not have reads as
    /// zeroes.
    fn fetch(inner: &Arc<Self>, id: u64, from: u64, into: Vec<u8>, first: Instant, done: ReadDone) {
        Inner::fetch_counted(
            inner,
            id,
            from,
            into,
            first,
            Box::new(move |read| done(read.map(|(into, _)| into))),
        );
    }

    /// As [`Inner::fetch`], answering too how many bytes the object had there.
    fn fetch_counted(
        inner: &Arc<Self>,
        id: u64,
        from: u64,
        into: Vec<u8>,
        first: Instant,
        done: CountedDone,
    ) {
        let key = inner.key(id);
        let by = Instant::now() + inner.settings.request;
        let again = Arc::clone(inner);
        let len = into.len();
        let asked = key.clone();
        inner.objects.read(
            &asked,
            from,
            into,
            by,
            Box::new(move |read| match read {
                Ok((mut into, Read::Bytes(got))) => {
                    let got = got.min(len);
                    into[got..].fill(0);
                    done(Ok((into, got)));
                }
                Ok((mut into, Read::Absent)) => {
                    into.fill(0);
                    done(Ok((into, 0)));
                }
                Err(Failure::Late | Failure::Throttled | Failure::Gone(_))
                    if first.elapsed() < again.settings.patience =>
                {
                    std::thread::spawn(move || {
                        std::thread::sleep(AGAIN_AFTER);
                        Inner::fetch_counted(&again, id, from, vec![0; len], first, done);
                    });
                }
                Err(failure) => done(Err(BucketError(format!(
                    "the bucket did not give {key}: {failure}"
                )))),
            }),
        );
    }
}

impl Inner {
    /// Waits until nothing asked of the store of the pieces `ids` can land.
    fn settled(&self, ids: &[u64]) {
        while let Some(at) = ids
            .iter()
            .filter_map(|id| self.objects.settled_by(&self.key(*id)))
            .max()
            .filter(|at| *at > Instant::now())
        {
            std::thread::sleep(at.saturating_duration_since(Instant::now()));
        }
    }

    /// Bytes of piece `id` from its start, of the writing `tag` names: none
    /// when the object is another writing now. Without a tag, or where the
    /// store reads on none, whatever writing is there.
    fn fetch_on(inner: &Arc<Self>, id: u64, tag: Option<ETag>, first: Instant, done: OnTagDone) {
        let Some(tag) = tag else {
            return Inner::fetch_counted(
                inner,
                id,
                0,
                vec![0; inner.piece()],
                first,
                Box::new(move |read| done(read.map(Some))),
            );
        };
        let key = inner.key(id);
        let by = Instant::now() + inner.settings.request;
        let again = Arc::clone(inner);
        let len = inner.piece();
        let asked = key.clone();
        inner.objects.read_if(
            &asked,
            0,
            vec![0; len],
            tag.clone(),
            by,
            Box::new(move |read| match read {
                Ok((mut into, Read::Bytes(got))) => {
                    let got = got.min(len);
                    into[got..].fill(0);
                    done(Ok(Some((into, got))));
                }
                // Gone since its HEAD: another writing than the tag's.
                Ok((_, Read::Absent)) | Err(Failure::Refused) => done(Ok(None)),
                Err(Failure::Denied(_)) => Inner::fetch_on(&again, id, None, first, done),
                Err(Failure::Late | Failure::Throttled | Failure::Gone(_))
                    if first.elapsed() < again.settings.patience =>
                {
                    std::thread::spawn(move || {
                        std::thread::sleep(AGAIN_AFTER);
                        Inner::fetch_on(&again, id, Some(tag), first, done);
                    });
                }
                Err(failure) => done(Err(BucketError(format!(
                    "the bucket did not give {key}: {failure}"
                )))),
            }),
        );
    }
}

impl Inner {
    /// Deletes pieces `ids`, all at once, each asked again within the
    /// volume's patience: answers those the bucket did not delete, and why.
    fn delete_pieces(inner: &Arc<Self>, ids: &[u64]) -> Vec<(u64, Failure)> {
        let (sent, came) = mpsc::channel();
        let first = Instant::now();
        for id in ids {
            Inner::tag_to_delete(inner, *id, first, sent.clone());
        }
        drop(sent);
        came.iter()
            .filter_map(|(id, deleted): (u64, Result<(), Failure>)| {
                deleted.err().map(|why| (id, why))
            })
            .collect()
    }

    /// The tag piece `id` has as its delete is ordered, taken once: every try
    /// of the delete is on it, so none that lands late takes a writing made
    /// after. No object there is a piece deleted already.
    fn tag_to_delete(
        inner: &Arc<Self>,
        id: u64,
        first: Instant,
        sent: mpsc::Sender<(u64, Result<(), Failure>)>,
    ) {
        let key = inner.key(id);
        let by = Instant::now() + inner.settings.request;
        let again = Arc::clone(inner);
        inner.objects.head(
            &key,
            by,
            Box::new(move |head| match head {
                Ok(None) => {
                    let _ = sent.send((id, Ok(())));
                }
                Ok(Some((_, Some(tag)))) => Inner::delete_piece(&again, id, tag, first, sent),
                Ok(Some((_, None))) => {
                    let _ = sent.send((
                        id,
                        Err(Failure::Denied(String::from(
                            "the store gave the piece no tag to delete it on",
                        ))),
                    ));
                }
                Err(Failure::Late | Failure::Throttled | Failure::Gone(_))
                    if first.elapsed() < again.settings.patience =>
                {
                    std::thread::spawn(move || {
                        std::thread::sleep(AGAIN_AFTER);
                        Inner::tag_to_delete(&again, id, first, sent);
                    });
                }
                Err(failure) => {
                    let _ = sent.send((id, Err(failure)));
                }
            }),
        );
    }

    /// Piece `id` deleted if it is still the writing `tag` names: another
    /// writing there now (refused) is not ours to delete, and done too.
    fn delete_piece(
        inner: &Arc<Self>,
        id: u64,
        tag: ETag,
        first: Instant,
        sent: mpsc::Sender<(u64, Result<(), Failure>)>,
    ) {
        let key = inner.key(id);
        let by = Instant::now() + inner.settings.request;
        let again = Arc::clone(inner);
        inner.objects.delete(
            &key,
            Some(tag.clone()),
            by,
            Box::new(move |deleted| match deleted {
                Err(Failure::Late | Failure::Throttled | Failure::Gone(_))
                    if first.elapsed() < again.settings.patience =>
                {
                    std::thread::spawn(move || {
                        std::thread::sleep(AGAIN_AFTER);
                        Inner::delete_piece(&again, id, tag, first, sent);
                    });
                }
                Ok(()) | Err(Failure::Refused) => {
                    let _ = sent.send((id, Ok(())));
                }
                deleted => {
                    let _ = sent.send((id, deleted));
                }
            }),
        );
    }
}

type OnTagDone = Box<dyn FnOnce(Result<Option<(Vec<u8>, usize)>, BucketError>) + Send>;

/// How many times a piece is read again on its tag when it was written
/// again between its HEAD and its GET, before the write that needs it fails.
const FILL_ROUNDS: u32 = 4;

type CountedDone = Box<dyn FnOnce(Result<(Vec<u8>, usize), BucketError>) + Send>;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

#[cfg(test)]
impl BucketPool {
    /// Runs `between` once, the next time a write has held a piece and not
    /// yet taken it.
    fn between_ensure_and_write(&self, between: impl FnOnce() + Send + 'static) {
        *self
            .inner
            .between
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Box::new(between));
    }
}
