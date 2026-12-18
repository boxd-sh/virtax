//! A narrow client of an S3-compatible object store: exactly the calls a pool
//! of the storage engine needs (ranged GET, whole and conditional PUT, append,
//! DELETE and DeleteObjects, HEAD, ListObjectsV2 for sweeps) and S3 Express One
//! Zone's sessions, over HTTP/1.1 on rustls, with deadlines in place of open-ended
//! waits.

mod client;
mod fetch;
mod host;
mod objects;
pub mod sign;
mod transport;
pub mod xml;

use std::fmt;
use std::time::Duration;

pub use client::{Addressing, Client, Config, Endpoint, Traffic};
pub use fetch::{Counts, Failed, Fetcher, Hedge, InFlight, Settings, Want};
pub use host::{HostCredentials, METADATA, NoHostKey};
pub use objects::{
    DeleteDone, Failure, Held, Objects, Probed, Read, ReadDone, Remote, WriteDone, probe,
};
pub use sign::{Credentials, Provider, Secret, Service, Token};
pub use transport::Wire;

/// A key of the bucket, at most 1024 bytes and never empty.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key(String);

impl Key {
    /// # Errors
    ///
    /// When the key is empty or longer than S3 takes.
    pub fn new(key: impl Into<String>) -> Result<Self, NotAKey> {
        let key = key.into();
        match key.len() {
            1..=1024 => Ok(Self(key)),
            _ => Err(NotAKey(key)),
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("a key is 1 to 1024 bytes: {0:?}")]
pub struct NotAKey(String);

/// An object's entity tag, quotes and all, as the store gives it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ETag(pub String);

impl ETag {
    #[must_use]
    pub fn new(tag: impl Into<String>) -> Self {
        Self(tag.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Bytes `start .. start + len` of an object; `len` is never 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    start: u64,
    len: u64,
}

impl Range {
    #[must_use]
    pub const fn new(start: u64, len: std::num::NonZeroU64) -> Self {
        Self {
            start,
            len: len.get(),
        }
    }

    #[must_use]
    pub const fn start(self) -> u64 {
        self.start
    }

    #[must_use]
    pub const fn length(self) -> u64 {
        self.len
    }

    fn header(self) -> String {
        format!("bytes={}-{}", self.start, self.start + self.len - 1)
    }
}

/// Where one part of a ranged read goes: `into` takes the object's bytes from
/// `at` on.
#[derive(Debug)]
pub struct Piece<'a> {
    pub at: u64,
    pub into: &'a mut [u8],
}

/// When a PUT may replace what is there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Condition {
    Always,
    /// Only if no object has the key (`If-None-Match: *`).
    IfAbsent,
    /// Only if the object there has this tag (`If-Match`).
    IfMatch(ETag),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub size: u64,
    pub etag: Option<ETag>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub key: Key,
    pub size: u64,
}

/// One page of a listing, and where the next one begins.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    pub objects: Vec<Listed>,
    pub next: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deadlines {
    pub connect: Duration,
    /// From sending a request to its answer's head.
    pub first_byte: Duration,
    /// The longest wait for the next part of a body.
    pub stall: Duration,
}

impl Default for Deadlines {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            first_byte: Duration::from_secs(5),
            stall: Duration::from_secs(5),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Connect,
    FirstByte,
    Stall,
}

/// Why a call did not do what it asked. [`Error::retryable`] says which may be
/// asked again unchanged.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no object has the key")]
    NotFound,
    #[error("the condition did not hold")]
    PreconditionFailed,
    #[error("another write of the key raced this one")]
    Conflict,
    #[error("the store asks for fewer requests (SlowDown)")]
    SlowDown { retry_after: Option<Duration> },
    #[error("the write offset is not the object's size")]
    WrongOffset,
    #[error("the object has as many parts as it may (10,000 in a directory bucket)")]
    TooManyParts,
    #[error("the store does not do this: {0}")]
    Unsupported(&'static str),
    #[error("the store answered {status}: {code:?} {message:?}")]
    Status {
        status: u16,
        code: Option<xml::Code>,
        message: Option<String>,
    },
    #[error("the body ended after {got} of {expected} bytes")]
    ShortBody { expected: u64, got: u64 },
    #[error("the body is longer than the {expected} bytes asked")]
    LongBody { expected: u64 },
    #[error("no answer in time ({0:?})")]
    Timeout(Phase),
    #[error("cannot reach the store: {0}")]
    Connect(#[source] std::io::Error),
    #[error("the connection failed: {0}")]
    Transport(#[source] hyper::Error),
    #[error("the request cannot be made: {0}")]
    Request(String),
    #[error("the reply cannot be read: {0}")]
    Reply(#[from] xml::XmlError),
    #[error("the request cannot be signed: {0}")]
    Sign(#[from] sign::SignError),
    #[error("no session: {0}")]
    NoSession(String),
    #[error("no key: {0}")]
    NoKey(String),
    #[error("no key from the host: {0}")]
    NoHostKey(#[from] host::NoHostKey),
    #[error("the object ends at {size}, before the range does")]
    Beyond { size: u64 },
}

impl Error {
    /// Whether asking again, unchanged, may succeed.
    #[must_use]
    pub const fn retryable(&self) -> bool {
        match self {
            Self::SlowDown { .. }
            | Self::Timeout(_)
            | Self::Connect(_)
            | Self::Transport(_)
            | Self::ShortBody { .. }
            | Self::Conflict
            | Self::NoSession(_)
            | Self::NoKey(_) => true,
            Self::Status { status, .. } => *status >= 500,
            Self::NotFound
            | Self::PreconditionFailed
            | Self::WrongOffset
            | Self::TooManyParts
            | Self::Beyond { .. }
            | Self::Unsupported(_)
            | Self::LongBody { .. }
            | Self::Request(_)
            | Self::Reply(_)
            | Self::Sign(_)
            | Self::NoHostKey(_) => false,
        }
    }
}
