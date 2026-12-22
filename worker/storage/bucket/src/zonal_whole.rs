//! Whole writes and deletes over what is there, on its tag (R2).
//!
//! On a writing not finalized, `G.s`: a read stream must give exactly the
//! tag (R5), then an open by G, its description compared, then a finish
//! carrying no bytes and the tag's crc32c, which the store takes only if the
//! object is still exactly those bytes. Only then the delete, create or move
//! on G, which the store takes whatever was appended to G. On a finalized
//! writing the finish is not needed: the delete, create or move on G alone.
//!
//! What a whole write over a writing with bytes becomes, by its shape:
//! - a Slot is created on G in place, finalized with its crc32c: readers
//!   check it reads whole, and take the newer slot;
//! - a Whole is written to a scratch object beside it, `{key}.scratch`, and
//!   moved onto the key on G: no reader sees it half written;
//! - a Grows, only when the pool asks it as held (the record said this
//!   worker holds the place), by scratch and move as a Whole, left
//!   unfinalized for its appends. Without held it is refused: a log piece
//!   written whole over a writing is the engine's bug.
//!
//! Over a writing with no bytes, any shape is created on G in place.
//!
//! A Grows is never finalized, not even when the pool fills it: the pool
//! does not say when a piece is full. Nothing correct needs it: an
//! unfinalized writing reads as any other, and every append is held to its
//! tag. What finalizing would add (the store's own check of the whole
//! crc32c, no take-over at all) the tags give already. Whether the store
//! holds a bucket to some number or age of unfinalized objects is not
//! known; the trials' Q7 asks it. If it does, a full piece is finalized.

use std::time::Instant;

use tonic::{Code, Status};

use super::streams::{Progress, Stream, refusal};
use super::{Inner, Tag, Tries, TryError};
use crate::google::storage::v2::{
    self as storage, AppendObjectSpec, BidiWriteObjectRequest, ObjectChecksums, WriteObjectSpec,
    bidi_write_object_request::FirstMessage, bidi_write_object_response::WriteStatus,
};
use crate::objects::{ETag, Failure, Shape, Tried};

/// The scratch object a whole write over `key` is written to first.
pub(super) fn scratch(key: &str) -> String {
    format!("{key}{SCRATCH}")
}

/// What a scratch object's key ends in.
pub(super) const SCRATCH: &str = ".scratch";

/// What is done on G once the writing is settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    Delete,
    Create,
    Move,
}

impl Inner {
    /// R2's settling of `key`'s writing `tag`: the tag read back exactly, and
    /// a writing not finalized finished on it with its crc32c, so that the
    /// store holds it to exactly those bytes before anything is done on G.
    async fn settle(
        &self,
        key: &str,
        tag: Tag,
        read: Option<Tag>,
        token: Option<String>,
    ) -> Result<(), TryError> {
        // A description just read is not asked again.
        let there = match read {
            Some(read) => Some((read, Vec::new())),
            None => {
                self.described(key, tag.generation, 0, 0, token.clone())
                    .await?
            }
        };
        match there {
            Some((there, _))
                if (there.generation, there.size, there.crc32c)
                    == (tag.generation, tag.size, tag.crc32c) =>
            {
                if there.finalized {
                    return Ok(());
                }
            }
            _ => return Err(refusal("the writing is not the tag")),
        }
        self.writes.drop_stream(key);
        let spec = AppendObjectSpec {
            bucket: self.bucket.clone(),
            object: key.to_owned(),
            generation: tag.generation,
            ..AppendObjectSpec::default()
        };
        let (opened, sent, mut answers, _busy) = self
            .open_stream(FirstMessage::AppendObjectSpec(spec), token.as_deref())
            .await?;
        let opened = Tag::described(&opened);
        if opened.map(|there| (there.generation, there.size, there.crc32c))
            != Some((tag.generation, tag.size, tag.crc32c))
        {
            return Err(refusal("the writing changed before its open"));
        }
        sent.send(BidiWriteObjectRequest {
            write_offset: i64::try_from(tag.size).unwrap_or(i64::MAX),
            finish_write: true,
            object_checksums: Some(ObjectChecksums {
                crc32c: Some(tag.crc32c),
                ..ObjectChecksums::default()
            }),
            ..BidiWriteObjectRequest::default()
        })
        .await
        .map_err(|_| Status::unavailable("the stream would not take the finish"))?;
        loop {
            let answer = answers
                .message()
                .await
                .map_err(|status| match status.code() {
                    // A finish whose crc32c is not the object's: the writing
                    // is not the tag.
                    Code::InvalidArgument => refusal("the writing's crc32c is not the tag's"),
                    _ => status.into(),
                })?
                .ok_or_else(|| Status::unavailable("the finish was not answered"))?;
            if let Some(WriteStatus::Resource(object)) = answer.write_status
                && object.finalize_time.is_some()
            {
                return Ok(());
            }
        }
    }

    /// Creates `key` on generation `on` with `content` in `shape`: a Grows
    /// keeps its stream.
    pub(super) async fn create_on(
        &self,
        key: &str,
        on: Option<i64>,
        content: &[u8],
        shape: Shape,
        token: Option<&str>,
    ) -> Result<Tag, TryError> {
        let spec = WriteObjectSpec {
            resource: Some(storage::Object {
                name: key.to_owned(),
                bucket: self.bucket.clone(),
                ..storage::Object::default()
            }),
            if_generation_match: on,
            appendable: Some(true),
            ..WriteObjectSpec::default()
        };
        let (object, sent, answers, busy) = self
            .open_stream(FirstMessage::WriteObjectSpec(spec), token)
            .await?;
        let mut stream = Stream {
            generation: object.generation,
            size: 0,
            crc32c: 0,
            sent,
            answers,
            last: Instant::now(),
            _busy: busy,
        };
        let finish = shape == Shape::Slot;
        let finished = self.send(&mut stream, content, finish).await?;
        let tag = Tag {
            generation: stream.generation,
            size: stream.size,
            crc32c: stream.crc32c,
            finalized: finished.is_some(),
        };
        if finished.is_none() && shape == Shape::Grows {
            self.writes.keep(key, stream);
        }
        Ok(tag)
    }

    /// Moves `from`, of generation `generation`, onto `key` on `on`.
    async fn move_onto(
        &self,
        from: &str,
        generation: i64,
        key: &str,
        on: i64,
        token: Option<&str>,
        ends: Instant,
    ) -> Result<Tag, TryError> {
        // The store holds a key to so many moves (ten at once, then about two
        // and a half a second): a key's moves are held to ten, then two. One
        // that cannot go before the try ends is not taken: the key is said
        // over its limit, as the store would say it.
        let (at, taken) = self
            .writes
            .reserve_move(key, ends)
            .map_err(TryError::MovesSpent)?;
        if let Some(at) = at {
            tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await;
        }
        let request = self.sendable(
            storage::MoveObjectRequest {
                bucket: self.bucket.clone(),
                source_object: from.to_owned(),
                destination_object: key.to_owned(),
                if_source_generation_match: Some(generation),
                if_generation_match: Some(on),
                ..storage::MoveObjectRequest::default()
            },
            token,
        )?;
        taken.sent();
        let moved = match self.reads.take().0.move_object(request).await {
            Ok(moved) => moved.into_inner(),
            // The scratch is not there: another process's sweep took it.
            // The key is untouched; asked again, the scratch is made again.
            Err(status) if status.code() == Code::NotFound => {
                return Err(TryError::ScratchGone(status));
            }
            Err(status) => return Err(status.into()),
        };
        Tag::described(&moved)
            .ok_or_else(|| Status::unavailable("a move answered with no crc32c").into())
    }

    /// One try of a whole write of `content` over `key`'s writing `tag`, or
    /// of its delete where `content` is none.
    #[expect(
        clippy::too_many_arguments,
        reason = "a whole write is its key, tag, bytes and shape, how it is asked, its token and progress"
    )]
    async fn whole_try(
        &self,
        key: &str,
        tag: Tag,
        content: Option<&[u8]>,
        shape: Shape,
        tried: Tried,
        token: Option<String>,
        progress: &mut Progress,
    ) -> Result<Tag, TryError> {
        // This try began now, past the gates: its end is the earlier of its
        // own time and the call's deadline, as the tries hold it to.
        let ends = progress
            .by
            .map_or(Instant::now() + self.settings.try_for, |by| {
                by.min(Instant::now() + self.settings.try_for)
            });
        let mut tag = tag;
        let mut read = None;
        if content.is_none() || progress.unsure || tried == Tried::Again {
            // A try before may have done it: the key is ours if it holds
            // exactly these bytes under another generation; still the tag's
            // writing, it is done again. A key gone is deleted, as a delete
            // asks.
            match (self.described(key, 0, 0, 0, token.clone()).await?, content) {
                (None, None) => return Ok(tag),
                (Some((there, _)), Some(content))
                    if there.generation != tag.generation
                        && there.size == content.len() as u64
                        && there.crc32c == crc32c::crc32c(content) =>
                {
                    // Moved: its scratch is gone with the move.
                    self.writes.scratched(key, false);
                    return Ok(there);
                }
                (Some((there, _)), _)
                    if (there.generation, there.size, there.crc32c)
                        == (tag.generation, tag.size, tag.crc32c) =>
                {
                    tag = there;
                    read = Some(there);
                }
                _ => return Err(refusal("the key holds another writing")),
            }
        }
        let after = match (content, shape) {
            (None, _) => After::Delete,
            (Some(_), _) if tag.size == 0 => After::Create,
            (Some(_), Shape::Slot) => After::Create,
            (Some(_), Shape::Whole) => After::Move,
            (Some(_), Shape::Grows) if tried == Tried::Held => After::Move,
            (Some(_), Shape::Grows) => {
                if self.writes.first_bug(key) {
                    tracing::error!(
                        key,
                        "a piece that grows was asked written whole over a writing without the record's word: the engine's bug; refused"
                    );
                }
                return Err(TryError::Store(Status::permission_denied(format!(
                    "{key}: a piece that grows written whole over a writing without the record's word: the engine's bug"
                ))));
            }
        };
        // Whether a try before this one may have made the scratch: taken
        // before this try marks itself unsure.
        let again = progress.unsure;
        progress.unsure = true;
        // The scratch is written before the writing is settled, so that the
        // settled writing waits on nothing but the move.
        let scratched = match (after, content) {
            (After::Move, Some(content)) => {
                let path = scratch(key);
                // Asked again (its move refused or cut): a scratch of these
                // very bytes, not finalized, is taken as it is, not created
                // again: one create of the scratch's name per rewrite.
                let kept = match again {
                    true => self
                        .described(&path, 0, 0, 0, token.clone())
                        .await?
                        .map(|(there, _)| there)
                        .filter(|there| {
                            !there.finalized
                                && there.size == content.len() as u64
                                && there.crc32c == crc32c::crc32c(content)
                        }),
                    false => None,
                };
                let made = match kept {
                    Some(kept) => kept,
                    None => {
                        self.create_on(&path, None, content, shape, token.as_deref())
                            .await?
                    }
                };
                self.writes.drop_stream(&path);
                self.writes.scratched(key, true);
                Some((path, made))
            }
            _ => None,
        };
        self.settle(key, tag, read, token.clone()).await?;
        self.writes.drop_stream(key);
        let done = match (after, content, scratched) {
            (After::Delete, _, _) => {
                let request = self.sendable(
                    storage::DeleteObjectRequest {
                        bucket: self.bucket.clone(),
                        object: key.to_owned(),
                        if_generation_match: Some(tag.generation),
                        ..storage::DeleteObjectRequest::default()
                    },
                    token.as_deref(),
                )?;
                match self.reads.take().0.delete_object(request).await {
                    Ok(_) => {}
                    Err(status) if status.code() == Code::NotFound => {}
                    Err(status) => return Err(status.into()),
                }
                if self.writes.take_scratch(key) {
                    self.forget_scratch(key, Instant::now() + self.settings.try_for)
                        .await;
                }
                tag
            }
            (After::Create, Some(content), _) => {
                self.create_on(key, Some(tag.generation), content, shape, token.as_deref())
                    .await?
            }
            (After::Move, Some(_), Some((path, made))) => {
                let moved = self
                    .move_onto(
                        &path,
                        made.generation,
                        key,
                        tag.generation,
                        token.as_deref(),
                        ends,
                    )
                    .await?;
                self.writes.scratched(key, false);
                moved
            }
            _ => return Err(Status::internal("a whole write with nothing to write").into()),
        };
        progress.unsure = false;
        Ok(done)
    }
}

impl super::Zonal {
    /// A whole write over `key`'s writing `tag`, or its delete where
    /// `content` is none.
    #[expect(
        clippy::too_many_arguments,
        reason = "a whole write is its key, tag, bytes and shape, how it is asked, its deadline and answer"
    )]
    pub(super) fn whole_over(
        &self,
        key: &str,
        tag: Tag,
        content: Option<bytes::Bytes>,
        shape: Shape,
        tried: Tried,
        by: Instant,
        done: Box<dyn FnOnce(Result<ETag, Failure>) + Send>,
    ) {
        if tried != Tried::Held && self.inner.writes.is_lost(key, tag.generation) {
            return done(Err(Failure::Refused));
        }
        let key = key.to_owned();
        self.spawn(move |inner| async move {
            let mut progress = Progress {
                generation: Some(tag.generation),
                unsure: false,
                by: Some(by),
            };
            let written = async {
                let mut tries = Tries::of_key(&inner, by, &key);
                loop {
                    let token = tries.token()?;
                    let asked = inner.whole_try(
                        &key,
                        tag,
                        content.as_deref(),
                        shape,
                        tried,
                        token,
                        &mut progress,
                    );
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

impl super::Zonal {
    /// Writes `data` as `key` over whatever is there, by a create with no
    /// condition: what the probe asks of a store, an object written and
    /// written again, and never a pool. Asked again after a cut, it is
    /// created again, over whatever the cut try left.
    pub(super) fn write_over_anything(
        &self,
        key: &str,
        data: bytes::Bytes,
        shape: Shape,
        by: Instant,
        done: Box<dyn FnOnce(Result<ETag, Failure>) + Send>,
    ) {
        let key = key.to_owned();
        self.spawn(move |inner| async move {
            let mut progress = Progress::default();
            let written = async {
                let mut tries = Tries::of_key(&inner, by, &key);
                loop {
                    let token = tries.token()?;
                    inner.writes.drop_stream(&key);
                    let asked = inner.create_on(&key, None, &data, shape, token.as_deref());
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
}
