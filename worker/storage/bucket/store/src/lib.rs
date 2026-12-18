//! An S3-compatible store in memory, for tests and the benchmark: the `s3s`
//! framework reads the requests and checks their SigV4 signatures; every write
//! takes one lock, so a conditional write or an append is atomic under racing
//! writers. Switches make it refuse what some stores refuse.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use s3s::auth::{S3Auth, SecretKey};
use s3s::config::{S3Config, StaticConfigProvider};
use s3s::dto::{
    CreateSessionInput, CreateSessionOutput, DeleteObjectInput, DeleteObjectOutput,
    DeleteObjectsInput, DeleteObjectsOutput, DeletedObject, ETag, ETagCondition, Error as Failed,
    GetObjectInput, GetObjectOutput, HeadObjectInput, HeadObjectOutput, ListObjectsV2Input,
    ListObjectsV2Output, Object, PutObjectInput, PutObjectOutput, SessionCredentials,
    StreamingBlob, Timestamp,
};
use s3s::service::S3ServiceBuilder;
use s3s::{S3, S3Error, S3ErrorCode, S3Request, S3Response, S3Result, s3_error};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub const ACCESS_KEY: &str = "AKIDTESTSTORE";
pub const SECRET_KEY: &str = "test-store-secret";
pub const BUCKET: &str = "bucket";
const MOST_LISTED: usize = 1000;

#[derive(Clone)]
struct Kept {
    data: Bytes,
    tag: String,
    /// What the next read gives in place of `data`, while reads lag writes.
    stale: Option<Bytes>,
}

/// One of the probe's questions the store answers wrongly when asked to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrong {
    /// A ranged GET is answered with the whole object.
    Ranges,
    /// The first read after an overwrite gives the writing before.
    StaleReads,
    /// `If-None-Match: *` is not kept: a create over an object succeeds.
    IfAbsent,
    /// `If-Match` is not kept: a write over another tag succeeds.
    IfMatch,
}

impl Wrong {
    const fn bit(self) -> u8 {
        match self {
            Self::Ranges => 1,
            Self::StaleReads => 2,
            Self::IfAbsent => 4,
            Self::IfMatch => 8,
        }
    }
}

#[derive(Default)]
struct State {
    objects: Mutex<BTreeMap<String, Kept>>,
    sessions: Mutex<BTreeMap<String, String>>,
    versions: AtomicU64,
    refuse_batch: AtomicBool,
    refuse_append: AtomicBool,
    wrong: AtomicU8,
    requests: AtomicU64,
}

/// The store, shared by its server and the test that looks into it.
#[derive(Clone, Default)]
pub struct Store {
    state: Arc<State>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Store {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// DeleteObjects answered 501, as a store that only deletes one at a time.
    pub fn refuse_batch_deletes(&self, refuse: bool) {
        self.state.refuse_batch.store(refuse, Ordering::Relaxed);
    }

    /// A write offset answered 501, as a store that does not append.
    pub fn refuse_appends(&self, refuse: bool) {
        self.state.refuse_append.store(refuse, Ordering::Relaxed);
    }

    /// Answers one of the probe's questions wrongly, as some stores do, or
    /// rightly again.
    pub fn answer_wrongly(&self, wrong: Wrong, wrongly: bool) {
        match wrongly {
            true => self.state.wrong.fetch_or(wrong.bit(), Ordering::Relaxed),
            false => self.state.wrong.fetch_and(!wrong.bit(), Ordering::Relaxed),
        };
    }

    fn wrong(&self, wrong: Wrong) -> bool {
        self.state.wrong.load(Ordering::Relaxed) & wrong.bit() != 0
    }

    #[must_use]
    pub fn object(&self, key: &str) -> Option<Bytes> {
        locked(&self.state.objects)
            .get(key)
            .map(|kept| kept.data.clone())
    }

    #[must_use]
    pub fn keys(&self) -> Vec<String> {
        locked(&self.state.objects).keys().cloned().collect()
    }

    pub fn insert(&self, key: &str, data: Bytes) {
        let tag = self.tag();
        locked(&self.state.objects).insert(
            key.to_owned(),
            Kept {
                data,
                tag,
                stale: None,
            },
        );
    }

    /// How many requests the store has answered.
    #[must_use]
    pub fn requests(&self) -> u64 {
        self.state.requests.load(Ordering::Relaxed)
    }

    fn tag(&self) -> String {
        format!(
            "\"v{}\"",
            self.state.versions.fetch_add(1, Ordering::Relaxed)
        )
    }

    fn counted(&self) {
        self.state.requests.fetch_add(1, Ordering::Relaxed);
    }

    /// Serves the store on a port of the loopback; dropping the handle's task
    /// stops it.
    ///
    /// # Errors
    ///
    /// When no port can be bound.
    pub async fn serve(&self) -> std::io::Result<(SocketAddr, JoinHandle<()>)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let at = listener.local_addr()?;
        let mut builder = S3ServiceBuilder::new(self.clone());
        builder.set_auth(Auth {
            state: Arc::clone(&self.state),
        });
        let mut config = S3Config::default();
        config.sig_v4_allowed_services = vec!["s3".to_owned(), "s3express".to_owned()];
        builder.set_config(Arc::new(StaticConfigProvider::new(Arc::new(config))));
        let service = builder.build();
        let task = tokio::spawn(async move {
            let http = Builder::new(TokioExecutor::new());
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    continue;
                };
                let _ = socket.set_nodelay(true);
                let connection = http
                    .serve_connection(TokioIo::new(socket), service.clone())
                    .into_owned();
                tokio::spawn(async move {
                    let _ = connection.await;
                });
            }
        });
        Ok((at, task))
    }
}

struct Auth {
    state: Arc<State>,
}

#[async_trait::async_trait]
impl S3Auth for Auth {
    async fn get_secret_key(&self, access_key: &str) -> S3Result<SecretKey> {
        if access_key == ACCESS_KEY {
            return Ok(SecretKey::from(SECRET_KEY));
        }
        locked(&self.state.sessions)
            .get(access_key)
            .map(|secret| SecretKey::from(secret.as_str()))
            .ok_or_else(|| s3_error!(InvalidAccessKeyId))
    }
}

async fn read(body: Option<StreamingBlob>) -> S3Result<Bytes> {
    let Some(body) = body else {
        return Ok(Bytes::new());
    };
    s3s::Body::from(body)
        .store_all_limited(usize::MAX)
        .await
        .map_err(|_| s3_error!(IncompleteBody))
}

fn matches(condition: &ETagCondition, tag: &str) -> bool {
    match condition {
        ETagCondition::Any => true,
        ETagCondition::ETag(ETag::Strong(want) | ETag::Weak(want)) => {
            tag.trim_matches('"') == want.trim_matches('"')
        }
    }
}

fn size(data: &Bytes) -> i64 {
    i64::try_from(data.len()).unwrap_or(i64::MAX)
}

#[async_trait::async_trait]
impl S3 for Store {
    async fn get_object(
        &self,
        req: S3Request<GetObjectInput>,
    ) -> S3Result<S3Response<GetObjectOutput>> {
        self.counted();
        let input = req.input;
        let kept = {
            let mut objects = locked(&self.state.objects);
            let kept = objects
                .get_mut(&input.key)
                .ok_or_else(|| s3_error!(NoSuchKey))?;
            let mut read = kept.clone();
            if let Some(stale) = kept.stale.take() {
                read.data = stale;
            }
            read
        };
        let len = u64::try_from(kept.data.len()).unwrap_or(u64::MAX);
        let range = input.range.filter(|_| !self.wrong(Wrong::Ranges));
        let (data, content_range) = match range {
            None => (kept.data.clone(), None),
            Some(range) => {
                let span = range.check(len)?;
                let (start, end) = (
                    usize::try_from(span.start).unwrap_or(usize::MAX),
                    usize::try_from(span.end).unwrap_or(usize::MAX),
                );
                (
                    kept.data.slice(start..end),
                    Some(format!("bytes {}-{}/{len}", span.start, span.end - 1)),
                )
            }
        };
        Ok(S3Response::new(GetObjectOutput {
            content_length: Some(size(&data)),
            body: Some(StreamingBlob::from(data)),
            content_range,
            e_tag: Some(ETag::Strong(kept.tag.trim_matches('"').to_owned())),
            ..Default::default()
        }))
    }

    async fn head_object(
        &self,
        req: S3Request<HeadObjectInput>,
    ) -> S3Result<S3Response<HeadObjectOutput>> {
        self.counted();
        let kept = locked(&self.state.objects)
            .get(&req.input.key)
            .cloned()
            .ok_or_else(|| s3_error!(NoSuchKey))?;
        Ok(S3Response::new(HeadObjectOutput {
            content_length: Some(size(&kept.data)),
            e_tag: Some(ETag::Strong(kept.tag.trim_matches('"').to_owned())),
            ..Default::default()
        }))
    }

    async fn put_object(
        &self,
        req: S3Request<PutObjectInput>,
    ) -> S3Result<S3Response<PutObjectOutput>> {
        self.counted();
        let PutObjectInput {
            body,
            key,
            if_match,
            if_none_match,
            write_offset_bytes,
            ..
        } = req.input;
        if write_offset_bytes.is_some() && self.state.refuse_append.load(Ordering::Relaxed) {
            return Err(s3_error!(NotImplemented));
        }
        let data = read(body).await?;
        let tag = self.tag();
        let mut objects = locked(&self.state.objects);
        let there = objects.get(&key);
        if let Some(condition) = &if_none_match
            && !self.wrong(Wrong::IfAbsent)
            && there.is_some()
            && matches(condition, there.map_or("", |kept| kept.tag.as_str()))
        {
            return Err(s3_error!(PreconditionFailed, "an object has the key"));
        }
        if let Some(condition) = if_match.as_ref().filter(|_| !self.wrong(Wrong::IfMatch)) {
            match there {
                Some(kept) if matches(condition, &kept.tag) => {}
                _ => return Err(s3_error!(PreconditionFailed, "the tag does not match")),
            }
        }
        let data = match write_offset_bytes {
            None => data,
            Some(offset) => {
                let had = there.map_or(0, |kept| size(&kept.data));
                if offset != had {
                    return Err(S3Error::with_message(
                        S3ErrorCode::Custom("InvalidWriteOffset".into()),
                        "the offset is not the object's size",
                    ));
                }
                let mut joined = there.map(|kept| kept.data.to_vec()).unwrap_or_default();
                joined.extend_from_slice(&data);
                Bytes::from(joined)
            }
        };
        let stale = there
            .filter(|_| self.wrong(Wrong::StaleReads))
            .map(|kept| kept.data.clone());
        objects.insert(
            key,
            Kept {
                data,
                tag: tag.clone(),
                stale,
            },
        );
        drop(objects);
        Ok(S3Response::new(PutObjectOutput {
            e_tag: Some(ETag::Strong(tag.trim_matches('"').to_owned())),
            ..Default::default()
        }))
    }

    async fn delete_object(
        &self,
        req: S3Request<DeleteObjectInput>,
    ) -> S3Result<S3Response<DeleteObjectOutput>> {
        self.counted();
        locked(&self.state.objects).remove(&req.input.key);
        Ok(S3Response::new(DeleteObjectOutput::default()))
    }

    async fn delete_objects(
        &self,
        req: S3Request<DeleteObjectsInput>,
    ) -> S3Result<S3Response<DeleteObjectsOutput>> {
        self.counted();
        if self.state.refuse_batch.load(Ordering::Relaxed) {
            return Err(s3_error!(NotImplemented));
        }
        let mut objects = locked(&self.state.objects);
        let deleted = req
            .input
            .delete
            .objects
            .into_iter()
            .map(|object| {
                objects.remove(&object.key);
                DeletedObject {
                    key: Some(object.key),
                    ..Default::default()
                }
            })
            .collect::<Vec<_>>();
        drop(objects);
        Ok(S3Response::new(DeleteObjectsOutput {
            deleted: Some(deleted),
            errors: Some(Vec::<Failed>::new()),
            ..Default::default()
        }))
    }

    async fn list_objects_v2(
        &self,
        req: S3Request<ListObjectsV2Input>,
    ) -> S3Result<S3Response<ListObjectsV2Output>> {
        self.counted();
        let input = req.input;
        let prefix = input.prefix.unwrap_or_default();
        let after = input.continuation_token.unwrap_or_default();
        let objects = locked(&self.state.objects);
        let mut listed: Vec<Object> = objects
            .range(after.clone()..)
            .filter(|(key, _)| key.starts_with(&prefix) && **key != after)
            .take(MOST_LISTED + 1)
            .map(|(key, kept)| Object {
                key: Some(key.clone()),
                size: Some(size(&kept.data)),
                e_tag: Some(ETag::Strong(kept.tag.trim_matches('"').to_owned())),
                ..Default::default()
            })
            .collect();
        drop(objects);
        let truncated = listed.len() > MOST_LISTED;
        listed.truncate(MOST_LISTED);
        let next = truncated
            .then(|| listed.last().and_then(|object| object.key.clone()))
            .flatten();
        Ok(S3Response::new(ListObjectsV2Output {
            key_count: Some(i32::try_from(listed.len()).unwrap_or(i32::MAX)),
            contents: Some(listed),
            is_truncated: Some(truncated),
            next_continuation_token: next,
            prefix: Some(prefix),
            ..Default::default()
        }))
    }

    async fn create_session(
        &self,
        _req: S3Request<CreateSessionInput>,
    ) -> S3Result<S3Response<CreateSessionOutput>> {
        self.counted();
        let n = self.state.versions.fetch_add(1, Ordering::Relaxed);
        let (access, secret) = (format!("SESSION{n}"), format!("session-secret-{n}"));
        locked(&self.state.sessions).insert(access.clone(), secret.clone());
        let expiration =
            Timestamp::from(std::time::SystemTime::now() + std::time::Duration::from_secs(300));
        Ok(S3Response::new(CreateSessionOutput {
            credentials: SessionCredentials {
                access_key_id: access,
                secret_access_key: secret,
                session_token: format!("token-{n}"),
                expiration,
            },
            ..Default::default()
        }))
    }
}
