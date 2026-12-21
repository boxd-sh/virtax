//! A narrow client of an S3-compatible object store: exactly the calls a pool
//! of the storage engine needs (ranged GET, whole and conditional PUT, append,
//! DELETE and DeleteObjects, HEAD, ListObjectsV2 for sweeps) and S3 Express One
//! Zone's sessions, over HTTP/1.1 on rustls, with deadlines in place of open-ended
//! waits.

mod client;
mod counted;
mod credentials;
mod fetch;
pub mod google;
mod google_token;
mod host;
mod layout;
mod memory;
mod objects;
mod open;
mod open_gcs;
mod pool;
mod probe;
mod remote;
pub mod sign;
mod transport;
pub mod xml;
pub mod zonal;

use std::fmt;
use std::time::Duration;

pub use client::{Addressing, Client, Config, Endpoint, ReadTimes, Traffic};
pub use counted::{Counts as BucketCounts, Failures};
pub use credentials::{BucketKey, provider};
pub use fetch::{Counts, Failed, FetchSettings, Fetcher, Hedge, InFlight, Retried, Want};
pub use google_token::{GOOGLE_METADATA, MetadataToken, NoGoogleToken};
pub use host::{HostCredentials, METADATA, NoHostKey};
pub use layout::{Found, LINE as LAYOUT_LINE, LayoutRefusal, MARKER as LAYOUT_MARKER, layout};
pub use memory::MemoryObjects;
pub use objects::{
    Condition, DeleteAnswer, ETag, Failure, Objects, Read, ReadAnswer, Shape, Tried, WriteAnswer,
};
pub use open::{Source, open, service};
pub use open_gcs::{GcsSource, Reach, gcs_at_risk, gcs_prefix, open_gcs, open_gcs_at};
pub use pool::{
    BucketError, BucketPool, HEADER, Holding, Holds, LAYOUT, PIECE, ReadDone, Settings, object_of,
    of_layout,
};
pub use probe::{Probed, Refusal, Tags, probe};
pub use remote::Remote;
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
    /// The slowest rate, in bytes a second, a request's body is let take to
    /// be sent: the wait for the answer's head starts with the body, so a
    /// large body over a busy link adds its own time to `first_byte`.
    pub sending: u64,
}

impl Deadlines {
    /// The wait for the head of the answer to a request whose body is `body`
    /// bytes long.
    #[must_use]
    pub fn first_byte_after(&self, body: u64) -> Duration {
        self.first_byte
            + Duration::from_micros(body.saturating_mul(1_000_000) / self.sending.max(1))
    }
}

impl Default for Deadlines {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            first_byte: Duration::from_secs(5),
            stall: Duration::from_secs(5),
            sending: 1 << 20,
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
