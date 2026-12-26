//! Write streams: a first writing created, a tail appended to, each answered
//! only once the store says it holds the bytes.
//!
//! - A first writing (IfAbsent) is a create on generation 0. A Slot or a Whole
//!   is finalized in its last message with its whole crc32c; a Grows is left
//!   open, its stream kept for the appends that follow.
//! - An append on `G.s` goes on this client's own stream of G at s (R1).
//!   Otherwise a read stream must give exactly the tag first (R5), then an open
//!   by G, its size and crc compared, and the write at s.
//! - No more than 512 KiB goes unflushed: each message is flushed (R6). A
//!   reader may see a message's bytes once it is flushed (the store shows
//!   them 512 KiB at a time), before the write is answered; the write is
//!   answered at a persisted size at its end.
//! - A refusal on (key, G) (FAILED_PRECONDITION, OUT_OF_RANGE or NOT_FOUND:
//!   [`refused_by`]) marks it lost: no open of G after,
//!   unless asked as held (R3).
//! - A try cut, or asked again, is settled by reading back: what the store
//!   holds past where it began is ours only if it is the start of these bytes,
//!   and the rest is written from where it ends (R4).
//! - A stream is closed when its writing is finalized, after `stream_idle`
//!   with no write, and beyond `MOST_STREAMS`, the longest idle first.
//! - A first open the store redirects is asked again once with its routing
//!   token, the token kept for every open after.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use prost::Message;
use tokio::sync::mpsc;
use tonic::Streaming;

use super::lanes::Busy;
use super::{Inner, Tag, Tries, TryError};
use crate::google::rpc::Status as Detailed;
use crate::google::storage::v2::{
    self as storage, AppendObjectSpec, BidiWriteObjectRedirectedError, BidiWriteObjectRequest,
    BidiWriteObjectResponse, ChecksummedData, ObjectChecksums, WriteObjectSpec,
    bidi_write_object_request::{Data, FirstMessage},
    bidi_write_object_response::WriteStatus,
};
use crate::objects::{ETag, Failure, Shape, Tried};

use std::time::{Duration, Instant};
use tonic::{Code, Status};

/// The most bytes in one message, each flushed: under a MiB unflushed, as a
/// reader past the answered end sees only what was flushed.
pub(super) const MESSAGE: usize = 512 << 10;
/// The most write streams kept at once.
pub(super) const MOST_STREAMS: usize = 512;
const REDIRECTED: &str = "type.googleapis.com/google.storage.v2.BidiWriteObjectRedirectedError";

/// One write stream of this client's: on which writing, how far the store
/// holds it, and that length's crc32c.
pub(super) struct Stream {
    pub(super) generation: i64,
    pub(super) size: u64,
    pub(super) crc32c: u32,
    pub(super) sent: mpsc::Sender<BidiWriteObjectRequest>,
    pub(super) answers: Streaming<BidiWriteObjectResponse>,
    pub(super) last: Instant,
    /// Its place on its connection.
    pub(super) _busy: Busy,
}

/// What the client keeps of its writes beyond one call.
#[derive(Default)]
pub(super) struct Writes {
    streams: Mutex<HashMap<String, Stream>>,
    /// Writings refused to this client: no open of them after, unless held.
    lost: Mutex<HashSet<(String, i64)>>,
    /// The routing token a redirect gave, by key.
    route: Mutex<HashMap<String, Routed>>,
    /// The routing token a read stream's redirect gave, by key.
    read_route: Mutex<HashMap<String, Routed>>,
    /// Keys whose last write was cut, and when.
    cut: Mutex<HashMap<String, Instant>>,
    /// Keys with a scratch object of this client's not moved onto them.
    scratches: Mutex<HashSet<String>>,
    /// For each key moved onto, the moves it has in hand and when that was
    /// said.
    moves: Mutex<HashMap<String, (f64, Instant)>>,
    /// Keys a whole write was refused for as the engine's bug, said once.
    bugs: Mutex<HashSet<String>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A refusal on the writing's condition, as this client words it to itself.
pub(super) fn refusal(why: &str) -> TryError {
    TryError::Store(Status::failed_precondition(why.to_owned()))
}

/// Whether the store refused the write itself, not the try: another writing
/// there, another writer of it, a wrong offset, a finalized object.
pub(super) fn refused_by(status: &Status) -> bool {
    matches!(
        status.code(),
        Code::FailedPrecondition | Code::OutOfRange | Code::NotFound
    )
}

/// The redirect a refused open carries, if it carries one.
fn redirect_of(status: &Status) -> Option<BidiWriteObjectRedirectedError> {
    if status.code() != Code::Aborted {
        return None;
    }
    Detailed::decode(status.details())
        .ok()?
        .details
        .into_iter()
        .find(|detail| detail.type_url == REDIRECTED)
        .and_then(|detail| BidiWriteObjectRedirectedError::decode(detail.value.as_slice()).ok())
}

const READ_REDIRECTED: &str = "type.googleapis.com/google.storage.v2.BidiReadObjectRedirectedError";

/// The redirect a refused read stream carries, if it carries one.
pub(super) fn read_redirect_of(
    status: &Status,
) -> Option<crate::google::storage::v2::BidiReadObjectRedirectedError> {
    if status.code() != Code::Aborted {
        return None;
    }
    Detailed::decode(status.details())
        .ok()?
        .details
        .into_iter()
        .find(|detail| detail.type_url == READ_REDIRECTED)
        .and_then(|detail| {
            crate::google::storage::v2::BidiReadObjectRedirectedError::decode(
                detail.value.as_slice(),
            )
            .ok()
        })
}

/// A routing token a redirect gave, and when it was last used.
pub(super) struct Routed {
    token: String,
    used: Instant,
}

/// A routing token unused this long is let go: a pool has many keys, and
/// a key not written or read a while is redirected again if need be.
const ROUTE_KEPT: Duration = Duration::from_secs(10 * 60);

/// The token kept for `key`, its use noted.
fn routed(routes: &Mutex<HashMap<String, Routed>>, key: &str) -> Option<String> {
    let mut routes = locked(routes);
    let routed = routes.get_mut(key)?;
    routed.used = Instant::now();
    Some(routed.token.clone())
}

/// Keeps `token` for `key`, letting go of those unused a while.
fn keep_route(routes: &Mutex<HashMap<String, Routed>>, key: &str, token: String) {
    let mut routes = locked(routes);
    let now = Instant::now();
    routes.retain(|_, routed| now.saturating_duration_since(routed.used) < ROUTE_KEPT);
    routes.insert(key.to_owned(), Routed { token, used: now });
}

/// Moves onto one key: so many at once, then so many a second, under what
/// the store took on 21 December 2026 (ten, then two and a half).
pub(super) const MOVES_AT_ONCE: f64 = 10.0;
pub(super) const MOVES_A_SECOND: f64 = 2.0;

impl Writes {
    /// The routing token `key`'s read streams were redirected with.
    pub(super) fn read_route(&self, key: &str) -> Option<String> {
        routed(&self.read_route, key)
    }

    pub(super) fn read_routed(&self, key: &str, token: String) {
        keep_route(&self.read_route, key, token);
    }

    /// Takes one of `key`'s moves, in one step, if it can go by `until`:
    /// when it may go (none if now), and the move taken, given back if it is
    /// dropped unsent (its try cut while it waited). Moves asked at once each
    /// take their own, the later ones later. None taken when the key's moves
    /// are spent past `until`: when the next would go.
    pub(super) fn reserve_move(
        &self,
        key: &str,
        until: Instant,
    ) -> Result<(Option<Instant>, MoveTaken<'_>), Instant> {
        let mut moves = locked(&self.moves);
        let now = Instant::now();
        moves.retain(|_, (left, since)| {
            *left + now.saturating_duration_since(*since).as_secs_f64() * MOVES_A_SECOND
                < MOVES_AT_ONCE
        });
        let (left, since) = moves.entry(key.to_owned()).or_insert((MOVES_AT_ONCE, now));
        *left = (*left + now.saturating_duration_since(*since).as_secs_f64() * MOVES_A_SECOND)
            .min(MOVES_AT_ONCE);
        *since = now;
        let at =
            (*left < 1.0).then(|| now + Duration::from_secs_f64((1.0 - *left) / MOVES_A_SECOND));
        if at.is_some_and(|at| at > until) {
            return Err(at.unwrap_or(now));
        }
        *left -= 1.0;
        Ok((
            at,
            MoveTaken {
                writes: self,
                key: key.to_owned(),
                sent: false,
            },
        ))
    }

    /// Gives `key`'s move back: it was taken and never sent.
    fn give_back_move(&self, key: &str) {
        if let Some((left, _)) = locked(&self.moves).get_mut(key) {
            *left = (*left + 1.0).min(MOVES_AT_ONCE);
        }
    }
}

/// A move of a key taken, given back if dropped before it is sent.
pub(super) struct MoveTaken<'a> {
    writes: &'a Writes,
    key: String,
    sent: bool,
}

impl MoveTaken<'_> {
    /// The move is asked of the store: it stays taken.
    pub(super) fn sent(mut self) {
        self.sent = true;
    }
}

impl Drop for MoveTaken<'_> {
    fn drop(&mut self) {
        if !self.sent {
            self.writes.give_back_move(&self.key);
        }
    }
}

/// How a write began, so that a try after a cut knows what may be its own.
#[derive(Default)]
pub(super) struct Progress {
    /// The generation this call created or opened.
    pub(super) generation: Option<i64>,
    /// A try sent something whose answer did not come.
    pub(super) unsure: bool,
    /// The call's deadline: a try's end is the earlier of it and the try's
    /// own time, counted from when the try begins (after the gates).
    pub(super) by: Option<Instant>,
}

impl Writes {
    fn take(&self, key: &str, idle: Duration) -> Option<Stream> {
        let stream = locked(&self.streams).remove(key)?;
        (stream.last.elapsed() < idle).then_some(stream)
    }

    pub(super) fn keep(&self, key: &str, mut stream: Stream) {
        stream.last = Instant::now();
        let mut streams = locked(&self.streams);
        streams.insert(key.to_owned(), stream);
        while streams.len() > MOST_STREAMS {
            let Some(oldest) = streams
                .iter()
                .min_by_key(|(_, stream)| stream.last)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            streams.remove(&oldest);
        }
    }

    /// Closes the streams idle longer than `idle`.
    pub(super) fn sweep(&self, idle: Duration) {
        locked(&self.streams).retain(|_, stream| stream.last.elapsed() < idle);
    }

    pub(super) fn drop_stream(&self, key: &str) {
        locked(&self.streams).remove(key);
    }

    /// Whether this is the first time `key` met the engine's bug here.
    pub(super) fn first_bug(&self, key: &str) -> bool {
        locked(&self.bugs).insert(key.to_owned())
    }

    /// Notes that `key` has a scratch object of ours not moved, or not.
    pub(super) fn scratched(&self, key: &str, left: bool) {
        let mut scratches = locked(&self.scratches);
        match left {
            true => scratches.insert(key.to_owned()),
            false => scratches.remove(key),
        };
    }

    /// Whether `key` has a scratch object of ours not moved, forgotten.
    pub(super) fn take_scratch(&self, key: &str) -> bool {
        locked(&self.scratches).remove(key)
    }

    pub(super) fn lose(&self, key: &str, generation: i64) {
        locked(&self.lost).insert((key.to_owned(), generation));
    }

    /// A new writing of `key` is this client's: what was lost of it before
    /// is no longer asked about.
    pub(super) fn renewed(&self, key: &str) {
        locked(&self.lost).retain(|(lost, _)| lost != key);
    }

    /// How many writings are lost to this client.
    #[cfg(test)]
    pub(super) fn lost_count(&self) -> usize {
        locked(&self.lost).len()
    }

    pub(super) fn is_lost(&self, key: &str, generation: i64) -> bool {
        locked(&self.lost).contains(&(key.to_owned(), generation))
    }

    /// Until when a write of `key` that was cut may still land.
    pub(super) fn settled_by(&self, key: &str, within: Duration) -> Option<Instant> {
        locked(&self.cut)
            .get(key)
            .map(|at| *at + within)
            .filter(|by| *by > Instant::now())
    }

    pub(super) fn ended(&self, key: &str, cut: bool) {
        let mut cuts = locked(&self.cut);
        match cut {
            true => {
                cuts.insert(key.to_owned(), Instant::now());
            }
            false => {
                cuts.remove(key);
            }
        }
    }
}

fn message(offset: u64, content: &[u8]) -> BidiWriteObjectRequest {
    BidiWriteObjectRequest {
        write_offset: i64::try_from(offset).unwrap_or(i64::MAX),
        data: Some(Data::ChecksummedData(ChecksummedData {
            content: content.to_vec(),
            crc32c: Some(crc32c::crc32c(content)),
        })),
        flush: true,
        ..BidiWriteObjectRequest::default()
    }
}

impl Inner {
    /// Opens a write stream by `first`: the store's description of the
    /// object, and the stream. A redirect is followed once.
    pub(super) async fn open_stream(
        &self,
        first: FirstMessage,
        token: Option<&str>,
    ) -> Result<
        (
            storage::Object,
            mpsc::Sender<BidiWriteObjectRequest>,
            Streaming<BidiWriteObjectResponse>,
            Busy,
        ),
        Status,
    > {
        let mut first = first;
        for asked in 0..2 {
            let key = match &first {
                FirstMessage::AppendObjectSpec(spec) => spec.object.clone(),
                FirstMessage::WriteObjectSpec(spec) => spec
                    .resource
                    .as_ref()
                    .map(|object| object.name.clone())
                    .unwrap_or_default(),
                FirstMessage::UploadId(_) => String::new(),
            };
            let route = routed(&self.writes.route, &key);
            if let (FirstMessage::AppendObjectSpec(spec), Some(route)) = (&mut first, &route) {
                spec.routing_token = Some(route.clone());
            }
            let (sent, asking) = mpsc::channel(4);
            sent.send(BidiWriteObjectRequest {
                first_message: Some(first.clone()),
                ..BidiWriteObjectRequest::default()
            })
            .await
            .map_err(|_| Status::unavailable("the stream would not take its first message"))?;
            let outgoing = futures_util::stream::unfold(asking, |mut asking| async move {
                asking.recv().await.map(|message| (message, asking))
            });
            let request = self.routed(outgoing, token, route.as_deref())?;
            let (mut client, busy) = self.write_lanes.take();
            let opened = async {
                let mut answers = client.bidi_write_object(request).await?.into_inner();
                match answers
                    .message()
                    .await?
                    .and_then(|answer| answer.write_status)
                {
                    Some(WriteStatus::Resource(object)) => Ok((object, answers)),
                    _ => Err(Status::unavailable("an open answered without its object")),
                }
            }
            .await;
            match opened {
                Ok((object, answers)) => return Ok((object, sent, answers, busy)),
                Err(status) if asked == 0 => match redirect_of(&status) {
                    Some(redirect) => {
                        if let Some(token) = redirect.routing_token {
                            keep_route(&self.writes.route, &key, token);
                        }
                    }
                    None => return Err(status),
                },
                Err(status) => return Err(status),
            }
        }
        Err(Status::unavailable("redirected again"))
    }

    /// Sends `content` at `stream`'s end, each message flushed, the last
    /// asking what the store holds; finalized with the whole object's crc32c
    /// where `finish`. Answers once the store holds it all.
    /// A stream that sent its bytes may have landed some of them, whatever
    /// it is answered: a RESOURCE_EXHAUSTED among its answers is marked so,
    /// and the tries take it as a cut, not a refusal of the whole.
    pub(super) async fn send(
        &self,
        stream: &mut Stream,
        content: &[u8],
        finish: bool,
    ) -> Result<Option<storage::Object>, TryError> {
        self.send_on(stream, content, finish)
            .await
            .map_err(|status| TryError::from(status).after_data())
    }

    async fn send_on(
        &self,
        stream: &mut Stream,
        content: &[u8],
        finish: bool,
    ) -> Result<Option<storage::Object>, Status> {
        let crc = crc32c::crc32c_append(stream.crc32c, content);
        let end = stream.size + content.len() as u64;
        let mut offset = stream.size;
        let mut parts: Vec<&[u8]> = content.chunks(MESSAGE).collect();
        if parts.is_empty() {
            parts.push(&[]);
        }
        let last = parts.len() - 1;
        for (at, part) in parts.into_iter().enumerate() {
            let mut asked = match part.is_empty() {
                true => BidiWriteObjectRequest {
                    write_offset: i64::try_from(offset).unwrap_or(i64::MAX),
                    flush: true,
                    ..BidiWriteObjectRequest::default()
                },
                false => message(offset, part),
            };
            if at == last {
                asked.state_lookup = true;
                if finish {
                    asked.finish_write = true;
                    asked.object_checksums = Some(ObjectChecksums {
                        crc32c: Some(crc),
                        ..ObjectChecksums::default()
                    });
                }
            }
            offset += part.len() as u64;
            super::Counted::add(&self.counted.sent, part.len() as u64);
            if stream.sent.send(asked).await.is_err() {
                break;
            }
        }
        loop {
            let answer = stream
                .answers
                .message()
                .await?
                .ok_or_else(|| Status::unavailable("the write stream ended unanswered"))?;
            // A store may answer each flush with what it holds, and a finish
            // with its size before its object: only the end answers, and a
            // finish only by its finalized object. A real failure ends the
            // stream with its own status.
            let size = match answer.write_status {
                Some(WriteStatus::PersistedSize(size)) => u64::try_from(size).ok(),
                Some(WriteStatus::Resource(object)) if finish && object.finalize_time.is_some() => {
                    stream.size = end;
                    stream.crc32c = crc;
                    return Ok(Some(object));
                }
                _ => continue,
            };
            match size {
                Some(size) if size == end && !finish => {
                    stream.size = end;
                    stream.crc32c = crc;
                    return Ok(None);
                }
                Some(size) if size > end => {
                    return Err(Status::unavailable("the store holds more than was sent"));
                }
                _ => {}
            }
        }
    }

    /// `key`'s writing `generation` as a read stream gives it, and its bytes
    /// `[from, from + len)`; none where there is no such writing.
    pub(super) async fn described(
        &self,
        key: &str,
        generation: i64,
        from: u64,
        len: usize,
        token: Option<String>,
    ) -> Result<Option<(Tag, Vec<u8>)>, Status> {
        let mut bytes = vec![0; len];
        match self
            .read_stream(key, generation, from, &mut bytes, token)
            .await
        {
            Ok((object, got)) => {
                let tag = Tag::described(&object)
                    .ok_or_else(|| Status::unavailable("a description with no crc32c"))?;
                bytes.truncate(got);
                Ok(Some((tag, bytes)))
            }
            Err(status) if status.code() == Code::NotFound => Ok(None),
            Err(status) => Err(status),
        }
    }

    /// Goes on with `content`, to be `key`'s writing `generation` from
    /// `base`: what the store holds of it past `base` must be the start of
    /// `content`, and the rest is written from where it ends, on a stream
    /// opened by the generation once a read stream gave its tag (R4, R5).
    #[expect(
        clippy::too_many_arguments,
        reason = "a writing is its key, generation, base and bytes, how it ends, what was just read of it and its token"
    )]
    async fn resume(
        &self,
        key: &str,
        generation: i64,
        base: u64,
        content: &[u8],
        finish: bool,
        read: Option<Tag>,
        token: Option<String>,
        progress: &mut Progress,
    ) -> Result<Tag, TryError> {
        let len = content.len();
        // A writing just read at exactly `base` is not read again.
        let there = match read.filter(|read| read.size == base) {
            Some(read) => Some((read, Vec::new())),
            None => {
                self.described(key, generation, base, len, token.clone())
                    .await?
            }
        };
        let Some((tag, held)) = there else {
            return Err(refusal("the writing is gone"));
        };
        let within = tag
            .size
            .checked_sub(base)
            .and_then(|past| usize::try_from(past).ok());
        let Some(within) = within.filter(|within| *within <= len) else {
            return Err(refusal("the writing holds what is not these bytes"));
        };
        // Judged on the bytes that came, never past them.
        if held.len() < within {
            return Err(TryError::Store(Status::unavailable(
                "the writing's description says more bytes than came of it",
            )));
        }
        if held[..within] != content[..within] {
            return Err(refusal("the writing holds other bytes"));
        }
        if tag.finalized {
            return match within == len && finish {
                true => Ok(tag),
                false => Err(refusal("the writing is finalized")),
            };
        }
        if within == len && !finish {
            return Ok(tag);
        }
        let spec = AppendObjectSpec {
            bucket: self.bucket.clone(),
            object: key.to_owned(),
            generation,
            ..AppendObjectSpec::default()
        };
        progress.unsure = true;
        let (opened, sent, answers, busy) = self
            .open_stream(FirstMessage::AppendObjectSpec(spec), token.as_deref())
            .await?;
        let opened_tag = Tag::described(&opened);
        if opened_tag != Some(tag) {
            // The writing changed between the read and the open: the open
            // took its stream all the same.
            return Err(refusal("the writing changed before its open"));
        }
        let mut stream = Stream {
            generation,
            size: tag.size,
            crc32c: tag.crc32c,
            sent,
            answers,
            last: Instant::now(),
            _busy: busy,
        };
        let finished = self.send(&mut stream, &content[within..], finish).await?;
        progress.unsure = false;
        let written = Tag {
            generation,
            size: stream.size,
            crc32c: stream.crc32c,
            finalized: finished.is_some(),
        };
        if finished.is_none() {
            self.writes.keep(key, stream);
        }
        Ok(written)
    }

    /// One try of a first writing of `key`.
    async fn create_try(
        &self,
        key: &str,
        content: &[u8],
        shape: Shape,
        tried: Tried,
        token: Option<String>,
        progress: &mut Progress,
    ) -> Result<Tag, TryError> {
        // A Slot alone is finalized: a Whole may grow by appends while it
        // is written (025).
        let finish = shape == Shape::Slot;
        if let Some(generation) = progress.generation {
            return self
                .resume(key, generation, 0, content, finish, None, token, progress)
                .await;
        }
        let spec = WriteObjectSpec {
            resource: Some(storage::Object {
                name: key.to_owned(),
                bucket: self.bucket.clone(),
                ..storage::Object::default()
            }),
            if_generation_match: Some(0),
            appendable: Some(true),
            ..WriteObjectSpec::default()
        };
        progress.unsure |= tried == Tried::Again;
        let settle = progress.unsure;
        progress.unsure = true;
        let opened = self
            .open_stream(FirstMessage::WriteObjectSpec(spec), token.as_deref())
            .await;
        let (object, sent, answers, busy) = match opened {
            Ok(opened) => opened,
            Err(status) if status.code() == Code::FailedPrecondition && settle => {
                // A create of these bytes may have been taken before: the
                // object there is ours if it holds their start.
                let there = self.described(key, 0, 0, 0, token.clone()).await?;
                let Some((tag, _)) = there else {
                    return Err(Status::unavailable("gone between the create and its read").into());
                };
                progress.generation = Some(tag.generation);
                return self
                    .resume(
                        key,
                        tag.generation,
                        0,
                        content,
                        finish,
                        None,
                        token,
                        progress,
                    )
                    .await;
            }
            Err(status) => {
                progress.unsure = settle;
                return Err(status.into());
            }
        };
        progress.generation = Some(object.generation);
        let mut stream = Stream {
            generation: object.generation,
            size: 0,
            crc32c: 0,
            sent,
            answers,
            last: Instant::now(),
            _busy: busy,
        };
        let finished = self.send(&mut stream, content, finish).await?;
        progress.unsure = false;
        let tag = Tag {
            generation: stream.generation,
            size: stream.size,
            crc32c: stream.crc32c,
            finalized: finished.is_some(),
        };
        if finished.is_none() {
            self.writes.keep(key, stream);
        }
        Ok(tag)
    }

    /// One try of an append of `content` to `key` at `tag`.
    async fn append_try(
        &self,
        key: &str,
        tag: Tag,
        content: &[u8],
        tried: Tried,
        token: Option<String>,
        progress: &mut Progress,
    ) -> Result<Tag, TryError> {
        // A stream of ours on another length of the writing is stale: taken
        // and dropped.
        if !progress.unsure
            && let Some(mut stream) = self.writes.take(key, self.settings.stream_idle)
            && stream.generation == tag.generation
            && stream.size == tag.size
            && stream.crc32c == tag.crc32c
        {
            progress.unsure = true;
            self.send(&mut stream, content, false).await?;
            progress.unsure = false;
            let written = Tag {
                generation: stream.generation,
                size: stream.size,
                crc32c: stream.crc32c,
                finalized: false,
            };
            self.writes.keep(key, stream);
            return Ok(written);
        }
        if tried == Tried::Again {
            progress.unsure = true;
        }
        let mut read = None;
        if !progress.unsure {
            // Nothing of these bytes can be there: the writing must be
            // exactly the tag before an open (R5).
            match self
                .described(key, tag.generation, 0, 0, token.clone())
                .await?
            {
                Some((there, _)) if there == tag => read = Some(there),
                _ => return Err(refusal("the writing is not the tag")),
            }
        }
        self.resume(
            key,
            tag.generation,
            tag.size,
            content,
            false,
            read,
            token,
            progress,
        )
        .await
    }
}

impl super::Zonal {
    pub(super) fn write_first(
        &self,
        key: &str,
        data: bytes::Bytes,
        shape: Shape,
        tried: Tried,
        by: Instant,
        done: crate::objects::WriteAnswer,
    ) {
        let key = key.to_owned();
        self.spawn(move |inner| async move {
            let mut progress = Progress::default();
            let written = async {
                let mut tries = Tries::of_key(&inner, by, &key);
                loop {
                    let token = tries.token()?;
                    let asked = inner.create_try(&key, &data, shape, tried, token, &mut progress);
                    if let Some(answer) = tries.ask(asked).await {
                        return answer;
                    }
                    progress.unsure = true;
                }
            }
            .await;
            done(inner.answered(&key, None, written, &progress));
        });
    }

    pub(super) fn append_at(
        &self,
        key: &str,
        tag: Tag,
        data: bytes::Bytes,
        tried: Tried,
        by: Instant,
        done: crate::objects::WriteAnswer,
    ) {
        if tried != Tried::Held && self.inner.writes.is_lost(key, tag.generation) {
            return done(Err(Failure::Refused));
        }
        let key = key.to_owned();
        self.spawn(move |inner| async move {
            let mut progress = Progress {
                generation: Some(tag.generation),
                unsure: false,
                by: None,
            };
            let written = async {
                let mut tries = Tries::of_key(&inner, by, &key);
                loop {
                    let token = tries.token()?;
                    let asked = inner.append_try(&key, tag, &data, tried, token, &mut progress);
                    if let Some(answer) = tries.ask(asked).await {
                        return answer;
                    }
                    progress.unsure = true;
                }
            }
            .await;
            done(inner.answered(&key, Some(tag.generation), written, &progress));
        });
    }
}

impl Inner {
    /// A write's answer: a refusal marks its writing lost; a cut one marks
    /// its key unsettled a while.
    pub(super) fn answered(
        &self,
        key: &str,
        generation: Option<i64>,
        written: Result<Tag, super::Ended>,
        progress: &Progress,
    ) -> Result<ETag, Failure> {
        match written {
            Ok(tag) => {
                self.writes.ended(key, false);
                if generation != Some(tag.generation) {
                    self.writes.renewed(key);
                }
                Ok(tag.etag())
            }
            Err(super::Ended::Said(status)) if refused_by(&status) => {
                self.writes.drop_stream(key);
                self.writes.ended(key, false);
                if let Some(generation) = progress.generation.or(generation) {
                    self.writes.lose(key, generation);
                }
                Err(Failure::Refused)
            }
            Err(ended) => {
                self.writes.drop_stream(key);
                self.writes.ended(key, progress.unsure);
                Err(ended.failure())
            }
        }
    }
}
