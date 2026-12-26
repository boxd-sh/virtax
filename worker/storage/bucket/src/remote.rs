use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::runtime::{Handle, Runtime};

use crate::objects::{
    Condition, DeleteAnswer, ETag, Failure, Objects, Read, ReadAnswer, Tried, WriteAnswer,
};
use crate::{Client, Config, Error, Failed, FetchSettings, Fetcher, Key};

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
    /// A directory bucket, which appends.
    appends: bool,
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
    pub fn start(
        config: Config,
        settings: FetchSettings,
        threads: NonZeroUsize,
    ) -> Result<Self, Error> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(threads.get())
            .thread_name("bucket")
            .enable_all()
            .build()
            .map_err(Error::Connect)?;
        let appends = config.service == crate::Service::S3Express;
        let client = runtime.block_on(Client::connect(config))?;
        Ok(Self {
            appends,
            fetcher: Fetcher::new(client, settings),
            handle: runtime.handle().clone(),
            runtime: Some(runtime),
        })
    }

    /// A task on the client's runtime that asks to wake every millisecond and
    /// records how late it woke: how long a ready task waits for a thread.
    #[must_use]
    pub fn lag_probe(&self) -> Arc<std::sync::Mutex<Vec<Duration>>> {
        let lags = Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = Arc::clone(&lags);
        self.handle.spawn(async move {
            loop {
                let asked = std::time::Instant::now();
                tokio::time::sleep(Duration::from_millis(1)).await;
                let late = asked.elapsed().saturating_sub(Duration::from_millis(1));
                kept.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(late);
                if Arc::strong_count(&kept) == 1 {
                    break;
                }
            }
        });
        lags
    }

    /// The client under it: its traffic and its first bytes' times.
    #[must_use]
    pub fn client(&self) -> Client {
        self.fetcher.client().clone()
    }

    /// The fetcher's counts: requests, retries, hedges and the hedges won.
    #[must_use]
    pub fn counts(&self) -> crate::fetch::Counts {
        self.fetcher.counts()
    }

    /// On a runtime the caller has, as the tests do.
    #[must_use]
    pub const fn on(fetcher: Fetcher, handle: Handle, appends: bool) -> Self {
        Self {
            appends,
            fetcher,
            handle,
            runtime: None,
        }
    }
}

impl Remote {}

fn key_of(key: &str) -> Result<Key, Failure> {
    Key::new(key).map_err(|error| Failure::Denied(error.to_string()))
}

impl Objects for Remote {
    fn traffic(&self) -> Option<crate::client::Traffic> {
        Some(self.fetcher.client().traffic())
    }

    fn retried(&self) -> Option<crate::fetch::Retried> {
        Some(self.fetcher.counts().retried)
    }

    fn read(&self, key: &str, from: u64, mut into: Vec<u8>, by: Instant, done: ReadAnswer) {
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

    fn read_if(
        &self,
        key: &str,
        from: u64,
        mut into: Vec<u8>,
        tag: ETag,
        by: Instant,
        done: ReadAnswer,
    ) {
        let (fetcher, key) = (self.fetcher.clone(), key_of(key));
        self.handle.spawn(async move {
            let read = match key {
                Err(failure) => Err(failure),
                Ok(key) => {
                    let by = tokio::time::Instant::from_std(by);
                    match fetcher
                        .fetch_whole_if(&key, from, &mut into, Some(&tag), by)
                        .await
                    {
                        Ok(count) => Ok(Read::Bytes(count)),
                        Err(Failed::Refused(Error::NotFound)) => Ok(Read::Absent),
                        Err(failed) => Err(failed.into()),
                    }
                }
            };
            done(read.map(|read| (into, read)));
        });
    }

    fn write(
        &self,
        key: &str,
        data: Bytes,
        condition: Condition,
        tried: Tried,
        _shape: crate::objects::Shape,
        by: Instant,
        done: WriteAnswer,
    ) {
        let (fetcher, key) = (self.fetcher.clone(), key_of(key));
        self.handle.spawn(async move {
            let written = match key {
                Err(failure) => Err(failure),
                Ok(key) => {
                    let by = tokio::time::Instant::from_std(by);
                    match fetcher
                        .store(&key, data.clone(), &condition, tried, by)
                        .await
                    {
                        Ok(tag) => Ok(tag),
                        Err(Failed::Unsure) => settle(&fetcher, &key, &data, by).await,
                        Err(failed) => Err(failed.into()),
                    }
                }
            };
            done(written);
        });
    }

    fn appends(&self) -> bool {
        self.appends
    }

    fn settled_by(&self, key: &str) -> Option<Instant> {
        let key = key_of(key).ok()?;
        self.fetcher.settled_by(&key)
    }

    fn append(
        &self,
        key: &str,
        offset: u64,
        data: Bytes,
        condition: Condition,
        tried: Tried,
        by: Instant,
        done: WriteAnswer,
    ) {
        let (fetcher, key) = (self.fetcher.clone(), key_of(key));
        self.handle.spawn(async move {
            let appended = match key {
                Err(failure) => Err(failure),
                Ok(key) => {
                    let tag = match &condition {
                        Condition::IfMatch(tag) => Some(tag),
                        Condition::Always | Condition::IfAbsent => None,
                    };
                    fetcher
                        .append(
                            &key,
                            offset,
                            data,
                            tag,
                            tried,
                            tokio::time::Instant::from_std(by),
                        )
                        .await
                        .map_err(|failed| match failed {
                            Failed::Refused(
                                Error::WrongOffset | Error::PreconditionFailed | Error::NotFound,
                            ) => Failure::Refused,
                            other => other.into(),
                        })
                }
            };
            done(appended);
        });
    }

    fn head(&self, key: &str, by: Instant, done: crate::objects::HeadAnswer) {
        let (client, key) = (self.fetcher.client().clone(), key_of(key));
        self.handle.spawn(async move {
            let head = match key {
                Err(failure) => Err(failure),
                Ok(key) => match tokio::time::timeout_at(
                    tokio::time::Instant::from_std(by),
                    client.head(&key),
                )
                .await
                {
                    Err(_) => Err(Failure::Late),
                    Ok(Err(error)) => Err(Failure::Gone(error.to_string())),
                    Ok(Ok(head)) => Ok(head.map(|head| (head.size, head.etag))),
                },
            };
            done(head);
        });
    }

    fn list(&self, prefix: &str, by: Instant, done: crate::objects::ListAnswer) {
        let (client, prefix) = (self.fetcher.client().clone(), prefix.to_owned());
        self.handle.spawn(async move {
            // Every page, up to the last: a list cut short at `by` is
            // answered late, never as all there is.
            let every = async {
                let mut keys = Vec::new();
                let mut after: Option<String> = None;
                loop {
                    let page = client.list(&prefix, after.as_deref()).await?;
                    keys.extend(
                        page.objects
                            .into_iter()
                            .map(|listed| listed.key.as_str().to_owned()),
                    );
                    match page.next {
                        Some(next) => after = Some(next),
                        None => return Ok::<_, Error>(keys),
                    }
                }
            };
            let listed =
                match tokio::time::timeout_at(tokio::time::Instant::from_std(by), every).await {
                    Err(_) => Err(Failure::Late),
                    Ok(Err(error)) if error.retryable() => Err(Failure::Gone(error.to_string())),
                    Ok(Err(error)) => Err(Failure::Denied(error.to_string())),
                    Ok(Ok(keys)) => Ok(keys),
                };
            done(listed);
        });
    }

    fn delete(&self, key: &str, tag: Option<ETag>, by: Instant, done: DeleteAnswer) {
        let (fetcher, key) = (self.fetcher.clone(), key_of(key));
        self.handle.spawn(async move {
            let deleted = match key {
                Err(failure) => Err(failure),
                Ok(key) => fetcher
                    .delete(&key, tag.as_ref(), tokio::time::Instant::from_std(by))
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
