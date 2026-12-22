//! The layout of a pool volume's objects, named by a marker object under
//! its prefix: read at the volume's open, before anything of it is read or
//! written, so that no worker of this build reads a pool of another layout
//! as its own.
//!
//! Only this build refuses the other's pool. No build from before the
//! layout marker may be given a pool this layout made: it reads no marker,
//! and finds "VXP" and the layout's byte where a segment's own header
//! ("VXSG") is, so it takes every place as one with no header of it yet. A
//! frozen layer is then not whole, and refused; but a live layer opens as
//! new, with nothing in it, and that worker writes it on, without headers,
//! over what the pool held.
//!
//! A marker that is not there is settled by one listing of the prefix. A
//! piece there means a pool made by an earlier build (a preview's, whose
//! objects had no piece header): refused, in words. None: the pool is new,
//! and the marker is written on there being none, before any piece. Two
//! workers opening a new pool at once both write it; the one refused reads
//! it and goes on.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::objects::{Condition, Failure, Objects, Read, Tried};

/// The marker object's name under a pool volume's prefix.
pub const MARKER: &str = "layout";

/// What the marker holds: the layout this build reads and writes.
pub const LINE: &str = "virtax bucket pool, layout 1: each object is a 16-byte piece header (VXP, the layout byte 1, twelve random bytes of the writing that put it whole), then the piece's bytes\n";

/// How long one question of the layout may take.
const ASKED: Duration = Duration::from_secs(30);

/// The most a marker may hold.
const MARKER_MOST: usize = 4096;

/// How the layout was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// The marker was there, this layout's.
    Marked,
    /// A new pool: the marker is written now.
    Written,
}

/// Why a pool volume is refused for its layout.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LayoutRefusal {
    #[error("the layout of the pool under {prefix} could not be asked: {why}")]
    Unreachable { prefix: String, why: String },
    #[error(
        "the pool under {prefix} is of another layout than this build's, and is not read: its marker says {said:?}"
    )]
    Other { prefix: String, said: String },
    #[error(
        "the pool under {prefix} was made by an earlier build (it has pieces such as {key} and no layout marker: a preview's pool, whose objects have no piece header), and is not read: give this pool volume a new prefix, or empty it"
    )]
    Earlier { prefix: String, key: String },
}

fn wait<T: Send + 'static>(ask: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> T {
    let (sent, came) = mpsc::channel();
    ask(Box::new(move |answer| {
        let _ = sent.send(answer);
    }));
    came.recv().expect("answered")
}

/// The marker's line, if there is a marker.
fn marker(objects: &dyn Objects, key: &str) -> Result<Option<String>, Failure> {
    let read =
        wait(|done| objects.read(key, 0, vec![0; MARKER_MOST], Instant::now() + ASKED, done))?;
    Ok(match read {
        (bytes, Read::Bytes(got)) => {
            Some(String::from_utf8_lossy(&bytes[..got.min(MARKER_MOST)]).into_owned())
        }
        (_, Read::Absent) => None,
    })
}

/// Whether `key` under `prefix` names a piece: `{prefix}/{8 hex}/{2 hex}`.
fn is_piece(prefix: &str, key: &str) -> bool {
    let Some(rest) = key
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_prefix('/'))
    else {
        return false;
    };
    let hex = |part: &str, len: usize| {
        part.len() == len && part.bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    matches!(rest.split_once('/'), Some((segment, piece)) if hex(segment, 8) && hex(piece, 2))
}

/// The layout of the pool volume under `prefix`: this build's, or refused.
///
/// # Errors
///
/// When the pool is of another layout, was made by an earlier build, or
/// cannot be asked.
pub fn layout(objects: &dyn Objects, prefix: &str) -> Result<Found, LayoutRefusal> {
    let key = format!("{prefix}/{MARKER}");
    let unreachable = |failure: Failure| LayoutRefusal::Unreachable {
        prefix: prefix.to_owned(),
        why: failure.to_string(),
    };
    let judged = |said: String| match said == LINE {
        true => Ok(Found::Marked),
        false => Err(LayoutRefusal::Other {
            prefix: prefix.to_owned(),
            said,
        }),
    };
    if let Some(said) = marker(objects, &key).map_err(unreachable)? {
        return judged(said);
    }
    let listed = wait(|done| objects.list(&format!("{prefix}/"), Instant::now() + ASKED, done))
        .map_err(unreachable)?;
    if let Some(piece) = listed.into_iter().find(|listed| is_piece(prefix, listed)) {
        return Err(LayoutRefusal::Earlier {
            prefix: prefix.to_owned(),
            key: piece,
        });
    }
    let written = wait(|done| {
        objects.write(
            &key,
            bytes::Bytes::from_static(LINE.as_bytes()),
            Condition::IfAbsent,
            Tried::First,
            crate::objects::Shape::Whole,
            Instant::now() + ASKED,
            done,
        )
    });
    match written {
        Ok(_) => Ok(Found::Written),
        // Another worker wrote it first: what it wrote is judged.
        Err(Failure::Refused) => match marker(objects, &key).map_err(unreachable)? {
            Some(said) => judged(said),
            None => Err(LayoutRefusal::Unreachable {
                prefix: prefix.to_owned(),
                why: String::from("the marker was refused as there, and then was not"),
            }),
        },
        Err(failure) => Err(unreachable(failure)),
    }
}
