use std::num::NonZeroUsize;
use std::time::Instant;

use bytes::Bytes;
use tokio::runtime::{Handle, Runtime};

use crate::{Client, Condition, Config, ETag, Error, Failed, Fetcher, Key, Settings};

pub type ReadDone = Box<dyn FnOnce(Result<(Vec<u8>, Read), Failure>) + Send>;
pub type WriteDone = Box<dyn FnOnce(Result<ETag, Failure>) + Send>;
pub type DeleteDone = Box<dyn FnOnce(Result<(), Failure>) + Send>;

/// What the pool asks of the object store, from the engine's threads: each call
/// returns at once and answers through `done`, on a thread of the store's own.
pub trait Objects: Send + Sync + 'static {
    /// Bytes `[from, from + into.len())` of `key` into `into`, all of one
    /// writing of the object.
    fn read(&self, key: &str, from: u64, into: Vec<u8>, by: Instant, done: ReadDone);
    /// The whole object, on its condition.
    fn write(&self, key: &str, data: Bytes, condition: Condition, by: Instant, done: WriteDone);
    /// An absent key counts as deleted.
    fn delete(&self, key: &str, by: Instant, done: DeleteDone);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    /// How many bytes the object had from `from`: fewer than asked where it ends.
    Bytes(usize),
    Absent,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Failure {
    #[error("the condition failed")]
    Refused,
    #[error("not done by the deadline")]
    Late,
    #[error("the store asked to slow down until the deadline")]
    Throttled,
    #[error("refused: {0}")]
    Denied(String),
    #[error("unreachable or failing until the deadline: {0}")]
    Gone(String),
}

impl From<Failed> for Failure {
    fn from(failed: Failed) -> Self {
        match failed {
            Failed::Refused(Error::PreconditionFailed) | Failed::Unsure => Self::Refused,
            Failed::Refused(error) => Self::Denied(error.to_string()),
            Failed::Deadline {
                last: Some(Error::SlowDown { .. }),
                ..
            } => Self::Throttled,
            Failed::Deadline {
                last: None | Some(Error::Timeout(_)),
                ..
            } => Self::Late,
            Failed::Deadline {
                last: Some(error), ..
            } => Self::Gone(error.to_string()),
        }
    }
}

/// [`Objects`] over a [`Fetcher`], on a runtime of its own.
///
/// Beside the trait, [`Remote::append`]: the tail written by appending to it,
/// where a directory bucket takes it.
pub struct Remote {
    fetcher: Fetcher,
    handle: Handle,
    runtime: Option<Runtime>,
}

impl Drop for Remote {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl Remote {
    /// Connects to `config`'s bucket on `threads` threads of its own.
    ///
    /// # Errors
    ///
    /// When the runtime cannot be made or the client cannot connect.
    pub fn start(config: Config, settings: Settings, threads: NonZeroUsize) -> Result<Self, Error> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(threads.get())
            .thread_name("bucket")
            .enable_all()
            .build()
            .map_err(Error::Connect)?;
        let client = runtime.block_on(Client::connect(config))?;
        Ok(Self {
            fetcher: Fetcher::new(client, settings),
            handle: runtime.handle().clone(),
            runtime: Some(runtime),
        })
    }

    /// On a runtime the caller has, as the tests do.
    #[must_use]
    pub const fn on(fetcher: Fetcher, handle: Handle) -> Self {
        Self {
            fetcher,
            handle,
            runtime: None,
        }
    }
}

impl Remote {
    /// `data` at the end of `key`, which is `offset` long (a directory
    /// bucket's write offset): a wrong offset is `Refused`, a store that does
    /// not append `Denied`.
    pub fn append(&self, key: &str, offset: u64, data: Bytes, by: Instant, done: WriteDone) {
        let (fetcher, key) = (self.fetcher.clone(), key_of(key));
        self.handle.spawn(async move {
            let appended = match key {
                Err(failure) => Err(failure),
                Ok(key) => fetcher
                    .append(&key, offset, data, tokio::time::Instant::from_std(by))
                    .await
                    .map_err(|failed| match failed {
                        Failed::Refused(Error::WrongOffset) => Failure::Refused,
                        other => other.into(),
                    }),
            };
            done(appended);
        });
    }
}

fn key_of(key: &str) -> Result<Key, Failure> {
    Key::new(key).map_err(|error| Failure::Denied(error.to_string()))
}

impl Objects for Remote {
    fn read(&self, key: &str, from: u64, mut into: Vec<u8>, by: Instant, done: ReadDone) {
        let (fetcher, key) = (self.fetcher.clone(), key_of(key));
        self.handle.spawn(async move {
            let read = match key {
                Err(failure) => Err(failure),
                Ok(key) => {
                    let by = tokio::time::Instant::from_std(by);
                    match fetcher.fetch_whole(&key, from, &mut into, by).await {
                        Ok(count) => Ok(Read::Bytes(count)),
                        Err(Failed::Refused(Error::NotFound)) => Ok(Read::Absent),
                        Err(failed) => Err(failed.into()),
                    }
                }
            };
            done(read.map(|read| (into, read)));
        });
    }

    fn write(&self, key: &str, data: Bytes, condition: Condition, by: Instant, done: WriteDone) {
        let (fetcher, key) = (self.fetcher.clone(), key_of(key));
        self.handle.spawn(async move {
            let written = match key {
                Err(failure) => Err(failure),
                Ok(key) => {
                    let by = tokio::time::Instant::from_std(by);
                    match fetcher.store(&key, data.clone(), &condition, by).await {
                        Ok(tag) => Ok(tag),
                        Err(Failed::Unsure) => settle(&fetcher, &key, &data, by).await,
                        Err(failed) => Err(failed.into()),
                    }
                }
            };
            done(written);
        });
    }

    fn delete(&self, key: &str, by: Instant, done: DeleteDone) {
        let (fetcher, key) = (self.fetcher.clone(), key_of(key));
        self.handle.spawn(async move {
            let deleted = match key {
                Err(failure) => Err(failure),
                Ok(key) => fetcher
                    .delete(&key, tokio::time::Instant::from_std(by))
                    .await
                    .map_err(Failure::from),
            };
            done(deleted);
        });
    }
}

/// A conditional write refused after an earlier try of it may have gone
/// through: it is ours if the object there now has our bytes, unchanged while
/// they were read.
async fn settle(
    fetcher: &Fetcher,
    key: &Key,
    data: &Bytes,
    by: tokio::time::Instant,
) -> Result<ETag, Failure> {
    let client = fetcher.client();
    let ours = tokio::time::timeout_at(by, async {
        let Some(before) = client.head(key).await? else {
            return Ok(None);
        };
        if before.size != u64::try_from(data.len()).unwrap_or(u64::MAX) {
            return Ok(None);
        }
        let mut there = vec![0; data.len()];
        let count =
            fetcher
                .fetch_whole(key, 0, &mut there, by)
                .await
                .map_err(|failed| match failed {
                    Failed::Refused(error) => error,
                    Failed::Deadline { .. } | Failed::Unsure => {
                        Error::Timeout(crate::Phase::FirstByte)
                    }
                })?;
        let after = client.head(key).await?;
        Ok::<_, Error>(
            (count == data.len() && there == data[..] && after.as_ref() == Some(&before))
                .then_some(before.etag)
                .flatten(),
        )
    })
    .await;
    match ours {
        Ok(Ok(Some(tag))) => Ok(tag),
        Ok(Ok(None)) => Err(Failure::Refused),
        Ok(Err(error)) => Err(Failure::Gone(error.to_string())),
        Err(_) => Err(Failure::Late),
    }
}

/// Whether the store kept one of the probe's questions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    Kept,
    Broken,
}

/// The store's answers to the four questions a storage server asks a bucket
/// before it serves anything of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Probed {
    pub ranged_read: Held,
    pub read_after_overwrite: Held,
    pub create_if_absent: Held,
    pub write_if_match: Held,
}

fn wait<T: Send + 'static>(ask: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> Result<T, Failure> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    ask(Box::new(move |answer| {
        let _ = send.send(answer);
    }));
    receive
        .recv()
        .map_err(|_| Failure::Gone("the store stopped".to_owned()))
}

const FIRST: &[u8] = b"virtax probe: the first writing";
const SECOND: &[u8] = b"virtax probe: the second writing, longer";

/// Asks the four questions of `objects` on `key`, which it writes and deletes,
/// from a thread that may wait: never from the store's own.
///
/// # Errors
///
/// When the store cannot be asked at all by `by`.
pub fn probe(objects: &dyn Objects, key: &str, by: Instant) -> Result<Probed, Failure> {
    let write = |data: &'static [u8], condition: Condition| {
        wait(|done| objects.write(key, Bytes::from_static(data), condition, by, done))?
    };
    let read =
        |from: u64, len: usize| wait(|done| objects.read(key, from, vec![0; len], by, done))?;
    let held = |kept: bool| match kept {
        true => Held::Kept,
        false => Held::Broken,
    };
    let first = write(FIRST, Condition::Always)?;
    write(SECOND, Condition::Always)?;
    let read_after_overwrite = match read(0, SECOND.len() + 1)? {
        (bytes, Read::Bytes(count)) => held(bytes[..count] == *SECOND),
        (_, Read::Absent) => Held::Broken,
    };
    let ranged_read = match read(14, 5) {
        Ok((bytes, Read::Bytes(5))) => held(bytes == SECOND[14..19]),
        Ok(_) | Err(Failure::Denied(_)) => Held::Broken,
        Err(failure) => return Err(failure),
    };
    let create_if_absent = match write(SECOND, Condition::IfAbsent) {
        Err(Failure::Refused) => Held::Kept,
        Ok(_) | Err(Failure::Denied(_)) => Held::Broken,
        Err(failure) => return Err(failure),
    };
    let write_if_match = match write(SECOND, Condition::IfMatch(first)) {
        Err(Failure::Refused) => Held::Kept,
        Ok(_) | Err(Failure::Denied(_)) => Held::Broken,
        Err(failure) => return Err(failure),
    };
    wait(|done| objects.delete(key, by, done))??;
    Ok(Probed {
        ranged_read,
        read_after_overwrite,
        create_if_absent,
        write_if_match,
    })
}
