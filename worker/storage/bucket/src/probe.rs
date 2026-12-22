//! What a storage server asks of a bucket before it serves anything of it: a
//! ranged read, a read at once after an overwrite, and the two conditional
//! writes. A bucket that fails any of them is refused: a bucket pool's only
//! fence is the tail's condition.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::objects::{Condition, ETag, Failure, Objects, Read, Tried};

/// What the probe found of a bucket it does not refuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Probed {
    /// The store keeps If-None-Match and If-Match.
    pub conditional: bool,
    /// The kind of tag it gives an object.
    pub tags: Tags,
}

/// The kind of tag a store gives an object, as the same bytes written twice
/// show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tags {
    /// Each writing its own: a request on a tag is never taken by a later
    /// writing.
    PerWriting,
    /// The same for the same bytes: a request on a tag is taken by a later
    /// writing of the same bytes.
    ByContent,
}

/// Why a bucket is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("the bucket could not be probed: {0}")]
    Unreachable(String),
    #[error("the bucket does not give a part of an object by its range: {0}")]
    RangedRead(String),
    #[error(
        "the bucket does not give an object as it was written last, read at once after it was written again: {0}"
    )]
    ReadAfterOverwrite(String),
    #[error(
        "the store takes no conditional writes: a bucket pool's fence needs them (a create on an object there taken: {if_absent}; a write on a tag no longer the object's taken: {stale}; a write on the object's own tag refused: {right})"
    )]
    NoConditions {
        if_absent: bool,
        stale: bool,
        right: bool,
    },
    #[error(
        "the store takes no conditional deletes: a delete that lands late would take a writing made after it was asked (a delete on a tag no longer the object's taken: {stale}; a delete on the object's own tag refused: {right})"
    )]
    NoConditionalDelete { stale: bool, right: bool },
}

impl std::fmt::Display for Tags {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::PerWriting => "tags per writing",
            Self::ByContent => "tags by content",
        })
    }
}

const PROBE: Duration = Duration::from_secs(30);

fn write(
    objects: &dyn Objects,
    key: &str,
    data: &[u8],
    condition: Condition,
) -> Result<ETag, Failure> {
    let (sent, came) = mpsc::channel();
    objects.write(
        key,
        bytes::Bytes::copy_from_slice(data),
        condition,
        Tried::First,
        // Written whole and written again whole, as the layout's marker is:
        // a zonal store takes a writing that grows written over only from
        // its holder.
        crate::objects::Shape::Whole,
        Instant::now() + PROBE,
        Box::new(move |written| {
            let _ = sent.send(written);
        }),
    );
    came.recv().unwrap_or(Err(Failure::Late))
}

fn read(
    objects: &dyn Objects,
    key: &str,
    from: u64,
    len: usize,
) -> Result<(Vec<u8>, Read), Failure> {
    let (sent, came) = mpsc::channel();
    objects.read(
        key,
        from,
        vec![0; len],
        Instant::now() + PROBE,
        Box::new(move |read| {
            let _ = sent.send(read);
        }),
    );
    came.recv().unwrap_or(Err(Failure::Late))
}

fn delete(objects: &dyn Objects, key: &str, tag: Option<ETag>) -> Result<(), Failure> {
    let (sent, came) = mpsc::channel();
    objects.delete(
        key,
        tag,
        Instant::now() + PROBE,
        Box::new(move |deleted| {
            let _ = sent.send(deleted);
        }),
    );
    came.recv().unwrap_or(Err(Failure::Late))
}

/// Probes the bucket under `prefix` with objects of its own, which it
/// deletes after.
pub fn probe(objects: &dyn Objects, prefix: &str) -> Result<Probed, Refusal> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let key = format!("{prefix}/probe-{stamp:x}");
    let probed = probe_at(objects, &key);
    let _ = delete(objects, &key, None);
    probed
}

fn probe_at(objects: &dyn Objects, key: &str) -> Result<Probed, Refusal> {
    let first: Vec<u8> = (0..8192u32).map(|at| (at % 251) as u8).collect();
    let etag = write(objects, key, &first, Condition::Always)
        .map_err(|failure| Refusal::Unreachable(failure.to_string()))?;
    match read(objects, key, 4096, 16) {
        Ok((part, Read::Bytes(16))) if part[..] == first[4096..4112] => {}
        Ok((_, read)) => {
            return Err(Refusal::RangedRead(format!(
                "asked for 16 bytes at 4096, got {read:?}"
            )));
        }
        Err(failure) => return Err(Refusal::RangedRead(failure.to_string())),
    }
    let second: Vec<u8> = first.iter().map(|byte| byte ^ 0xff).collect();
    let etag_second = write(objects, key, &second, Condition::Always)
        .map_err(|failure| Refusal::Unreachable(failure.to_string()))?;
    match read(objects, key, 0, second.len()) {
        Ok((again, Read::Bytes(got))) if got == second.len() && again == second => {}
        Ok(_) => {
            return Err(Refusal::ReadAfterOverwrite(String::from(
                "the read gave the first writing",
            )));
        }
        Err(failure) => return Err(Refusal::ReadAfterOverwrite(failure.to_string())),
    }
    let absent_kept = matches!(
        write(objects, key, &first, Condition::IfAbsent),
        Err(Failure::Refused)
    );
    let match_kept = etag != etag_second
        && matches!(
            write(objects, key, &first, Condition::IfMatch(etag.clone())),
            Err(Failure::Refused)
        );
    // And a write on the object's own tag is taken: a store that refuses
    // every If-Match would fence every tail at its second flush.
    let right = write(
        objects,
        key,
        &second,
        Condition::IfMatch(etag_second.clone()),
    )
    .ok();
    // That write puts the second writing's bytes again: its tag says what
    // kind the store gives.
    let tags = match &right {
        Some(again) if *again == etag_second => Tags::ByContent,
        _ => Tags::PerWriting,
    };
    let right_kept = right.is_some();
    if !(absent_kept && match_kept && right_kept) {
        return Err(Refusal::NoConditions {
            if_absent: !absent_kept,
            stale: !match_kept,
            right: !right_kept,
        });
    }
    // A delete on the first writing's tag leaves the second; one on the
    // object's own tag takes it.
    let stale_kept = matches!(
        delete(objects, key, Some(etag.clone())),
        Err(Failure::Refused)
    ) && matches!(read(objects, key, 0, 16), Ok((_, Read::Bytes(16))));
    let right_taken = delete(objects, key, right).is_ok()
        && matches!(read(objects, key, 0, 16), Ok((_, Read::Absent)));
    if !(stale_kept && right_taken) {
        return Err(Refusal::NoConditionalDelete {
            stale: !stale_kept,
            right: !right_taken,
        });
    }
    let conditional = true;
    Ok(Probed { conditional, tags })
}
