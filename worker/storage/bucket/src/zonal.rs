//! [`Objects`] over a zonal bucket of Google Cloud Storage, by the store's own
//! gRPC protocol (google.storage.v2), on a runtime of its own: every call
//! from a caller's thread is asked there and answered through its callback.
//!
//! A writing's tag is `G.size.crc32c`, `.f` added once it is finalized: the
//! object's generation, its length and its whole crc32c, as a read stream
//! gives them. Reads, HEADs and listings go by read streams and unary calls;
//! an object's metadata by a unary read is stale while it is written, so it
//! is never asked.
//!
//! Writes and appends go by write streams, not served yet: they are answered
//! `Denied`. So is a delete on a tag not finalized, which is the write
//! stream's to settle first.

use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tokio::runtime::{Handle, Runtime};
use tonic::transport::{Channel, Endpoint};
use tonic::{Code, Status};

use crate::google::storage::v2::{
    self as storage, BidiReadObjectRequest, BidiReadObjectSpec, ReadRange,
    storage_client::StorageClient,
};
use crate::objects::{
    Condition, DeleteAnswer, ETag, Failure, HeadAnswer, ListAnswer, Objects, Read, ReadAnswer,
    Shape, Tried, WriteAnswer,
};
use crate::transport::Wire;

/// The least time apart two whole writings of one name: a zonal bucket takes
/// ten creates of a name in ten seconds, and a checkpoint's two slots take
/// turns, five of each.
pub const REWRITES_APART: Duration = Duration::from_secs(1);

/// The tag of a writing: its generation, length and whole crc32c, and
/// whether it is finalized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tag {
    pub generation: i64,
    pub size: u64,
    pub crc32c: u32,
    pub finalized: bool,
}

impl Tag {
    #[must_use]
    pub fn etag(self) -> ETag {
        let finalized = match self.finalized {
            true => ".f",
            false => "",
        };
        ETag::new(format!(
            "{}.{}.{:08x}{finalized}",
            self.generation, self.size, self.crc32c
        ))
    }

    /// The tag an ETag names; none when it is not one of this client's.
    #[must_use]
    pub fn of(etag: &ETag) -> Option<Self> {
        let mut parts = etag.as_str().split('.');
        let generation = parts.next()?.parse().ok()?;
        let size = parts.next()?.parse().ok()?;
        let crc = parts.next()?;
        if crc.len() != 8 {
            return None;
        }
        let crc32c = u32::from_str_radix(crc, 16).ok()?;
        let finalized = match parts.next() {
            None => false,
            Some("f") => true,
            Some(_) => return None,
        };
        match parts.next() {
            None => Some(Self {
                generation,
                size,
                crc32c,
                finalized,
            }),
            Some(_) => None,
        }
    }

    /// The tag of an object as the store describes it; none where it gives
    /// no crc32c.
    fn described(object: &storage::Object) -> Option<Self> {
        Some(Self {
            generation: object.generation,
            size: u64::try_from(object.size).ok()?,
            crc32c: object.checksums.as_ref()?.crc32c?,
            finalized: object.finalize_time.is_some(),
        })
    }
}

/// The bearer token every call carries, from whatever gives it.
pub trait Bearer: Send + Sync + 'static {
    /// The token to send now; none to send none.
    fn token(&self) -> Option<String>;

    /// The store refused `token` as unauthenticated: the next one asked
    /// should be fresh.
    fn refused(&self, token: &str) {
        let _ = token;
    }
}

/// No token: a store that asks for none.
pub struct NoToken;

impl Bearer for NoToken {
    fn token(&self) -> Option<String> {
        None
    }
}

/// One token, always.
pub struct FixedToken(pub String);

impl Bearer for FixedToken {
    fn token(&self) -> Option<String> {
        Some(self.0.clone())
    }
}

/// How long each try may take, and how long to wait between tries.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub try_for: Duration,
    pub first_back_off: Duration,
    pub most_back_off: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            try_for: Duration::from_secs(10),
            first_back_off: Duration::from_millis(50),
            most_back_off: Duration::from_secs(1),
        }
    }
}

/// Where the bucket is and how it is reached.
pub struct Config {
    /// The bucket's name, alone.
    pub bucket: String,
    /// The endpoint's name, as TLS checks it.
    pub host: String,
    pub port: u16,
    /// An address to reach it at, the name not looked up; none to look it up.
    pub address: Option<SocketAddr>,
    pub wire: Wire,
    pub bearer: Arc<dyn Bearer>,
    pub settings: Settings,
}

/// Why a call did not do what it asked: the store's word on it, or a failure
/// trying asked again could not mend.
enum Ended {
    Said(Status),
    Failed(Failure),
}

fn said(status: &Status) -> String {
    format!("{:?}: {}", status.code(), status.message())
}

impl Ended {
    /// As a failure, the store's word taken as a refusal of the key.
    fn failure(self) -> Failure {
        match self {
            Self::Said(status) => Failure::Denied(said(&status)),
            Self::Failed(failure) => failure,
        }
    }
}

struct Inner {
    client: StorageClient<Channel>,
    /// `projects/_/buckets/NAME`.
    bucket: String,
    bearer: Arc<dyn Bearer>,
    settings: Settings,
}

/// The zonal bucket's client.
pub struct Zonal {
    inner: Arc<Inner>,
    handle: Handle,
    runtime: Option<Runtime>,
}

impl Drop for Zonal {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// Whether a try that ended so is worth asking again, and what it says if
/// none is taken by the deadline.
fn again(status: &Status) -> Option<Failure> {
    match status.code() {
        Code::ResourceExhausted => Some(Failure::Throttled),
        Code::DeadlineExceeded => Some(Failure::Late),
        Code::Unavailable
        | Code::Aborted
        | Code::Internal
        | Code::Unknown
        | Code::Cancelled
        | Code::DataLoss => Some(Failure::Gone(said(status))),
        _ => None,
    }
}

/// The tries of one call, within its deadline: each try within `try_for`,
/// a refused token renewed once, a store that says something trying again
/// cannot change answered at once.
struct Tries<'a> {
    inner: &'a Inner,
    by: Instant,
    back_off: Duration,
    last: Failure,
    renewed: bool,
    token: Option<String>,
}

impl<'a> Tries<'a> {
    fn new(inner: &'a Inner, by: Instant) -> Self {
        Self {
            inner,
            by,
            back_off: inner.settings.first_back_off,
            last: Failure::Late,
            renewed: false,
            token: None,
        }
    }

    /// The token for the next try; the last failure once the deadline has
    /// passed.
    fn token(&mut self) -> Result<Option<String>, Ended> {
        if Instant::now() >= self.by {
            return Err(Ended::Failed(self.last.clone()));
        }
        self.token = self.inner.bearer.token();
        Ok(self.token.clone())
    }

    /// One try: its answer, or none to try again, after waiting where the
    /// store asked to.
    async fn ask<T>(
        &mut self,
        asked: impl Future<Output = Result<T, Status>>,
    ) -> Option<Result<T, Ended>> {
        let until = self.by.min(Instant::now() + self.inner.settings.try_for);
        let status =
            match tokio::time::timeout_at(tokio::time::Instant::from_std(until), asked).await {
                Ok(Ok(answered)) => return Some(Ok(answered)),
                Ok(Err(status)) => status,
                Err(_) => {
                    self.last = Failure::Late;
                    return None;
                }
            };
        if status.code() == Code::Unauthenticated && !self.renewed {
            self.renewed = true;
            if let Some(token) = &self.token {
                self.inner.bearer.refused(token);
            }
            return None;
        }
        let Some(failure) = again(&status) else {
            return Some(Err(Ended::Said(status)));
        };
        self.last = failure;
        let wake = Instant::now() + self.back_off;
        if wake >= self.by {
            return Some(Err(Ended::Failed(self.last.clone())));
        }
        tokio::time::sleep_until(tokio::time::Instant::from_std(wake)).await;
        self.back_off = (self.back_off * 2).min(self.inner.settings.most_back_off);
        None
    }
}

impl Inner {
    /// `message` with the token and the bucket's routing parameter.
    fn sendable<T>(&self, message: T, token: Option<&str>) -> Result<tonic::Request<T>, Status> {
        let mut request = tonic::Request::new(message);
        let metadata = request.metadata_mut();
        let params = format!("bucket={}", self.bucket);
        metadata.insert(
            "x-goog-request-params",
            params
                .parse()
                .map_err(|_| Status::invalid_argument(format!("no header of {params}")))?,
        );
        if let Some(token) = token {
            metadata.insert(
                "authorization",
                format!("Bearer {token}")
                    .parse()
                    .map_err(|_| Status::unauthenticated("a token that is no header"))?,
            );
        }
        Ok(request)
    }

    /// One read stream: `key`'s description, of generation `generation`
    /// where one is given, and `[from, from + into.len())` of it into
    /// `into` when a length is asked; how many bytes came, from `from` on.
    async fn read_stream(
        &self,
        key: &str,
        generation: i64,
        from: u64,
        into: &mut [u8],
        token: Option<String>,
    ) -> Result<(storage::Object, usize), Status> {
        let spec = BidiReadObjectSpec {
            bucket: self.bucket.clone(),
            object: key.to_owned(),
            generation,
            ..BidiReadObjectSpec::default()
        };
        let ranges = match into.len() {
            0 => Vec::new(),
            len => vec![ReadRange {
                read_offset: i64::try_from(from)
                    .map_err(|_| Status::out_of_range("a read past what an offset holds"))?,
                read_length: i64::try_from(len)
                    .map_err(|_| Status::out_of_range("a read longer than a length holds"))?,
                read_id: 1,
            }],
        };
        let ranges_asked_none = ranges.is_empty();
        let first = BidiReadObjectRequest {
            read_object_spec: Some(spec),
            read_ranges: ranges,
        };
        let request = self.sendable(futures_util::stream::iter([first]), token.as_deref())?;
        let mut answers = self
            .client
            .clone()
            .bidi_read_object(request)
            .await?
            .into_inner();
        let mut described = None;
        let mut got = 0usize;
        // A read of no range ends with the description.
        let mut ended = ranges_asked_none;
        while !(ended && described.is_some()) {
            let Some(answer) = answers.message().await? else {
                return Err(Status::unavailable(
                    "the read stream ended before its range",
                ));
            };
            if let Some(object) = answer.metadata {
                described = Some(object);
            }
            for range in answer.object_data_ranges {
                let data = range.checksummed_data.unwrap_or_default();
                if data
                    .crc32c
                    .is_some_and(|crc| crc != crc32c::crc32c(&data.content))
                {
                    return Err(Status::data_loss("a range's bytes and its crc32c differ"));
                }
                let at = range
                    .read_range
                    .map_or(from, |read| u64::try_from(read.read_offset).unwrap_or(from));
                let within = usize::try_from(at.saturating_sub(from)).unwrap_or(usize::MAX);
                let end = within.saturating_add(data.content.len());
                let Some(place) = into.get_mut(within..end) else {
                    return Err(Status::data_loss("a range's bytes past what was asked"));
                };
                place.copy_from_slice(&data.content);
                got = got.max(end);
                ended |= range.range_end;
            }
        }
        let described = described.ok_or_else(|| Status::unavailable("no description"))?;
        Ok((described, got))
    }
}

impl Zonal {
    /// Reaches `config`'s bucket on `threads` threads of its own. Nothing is
    /// asked of it until a call is.
    ///
    /// # Errors
    ///
    /// When the runtime cannot be made or the endpoint cannot be named.
    pub fn start(config: Config, threads: NonZeroUsize) -> Result<Self, std::io::Error> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(threads.get())
            .thread_name("zonal")
            .enable_all()
            .build()?;
        let channel = {
            let _entered = runtime.enter();
            channel(&config)?
        };
        Ok(Self {
            inner: Arc::new(Inner {
                client: StorageClient::new(channel)
                    .max_decoding_message_size(usize::MAX)
                    .max_encoding_message_size(usize::MAX),
                bucket: format!("projects/_/buckets/{}", config.bucket),
                bearer: config.bearer,
                settings: config.settings,
            }),
            handle: runtime.handle().clone(),
            runtime: Some(runtime),
        })
    }

    fn spawn<F, Fut>(&self, work: F)
    where
        F: FnOnce(Arc<Inner>) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.handle.spawn(work(Arc::clone(&self.inner)));
    }
}

/// HTTP/2 to the endpoint, kept alive by pings so that a dead path is found
/// before a call is; over TLS, ours.
fn channel(config: &Config) -> Result<Channel, std::io::Error> {
    let scheme = match config.wire {
        Wire::Plain => "http",
        Wire::Tls(_) => "https",
    };
    let endpoint = Endpoint::from_shared(format!("{scheme}://{}:{}", config.host, config.port))
        .map_err(std::io::Error::other)?
        .http2_keep_alive_interval(Duration::from_secs(30))
        .keep_alive_timeout(Duration::from_secs(10))
        .keep_alive_while_idle(true)
        .tcp_nodelay(true)
        .connect_timeout(Duration::from_secs(5));
    let (host, port, address) = (config.host.clone(), config.port, config.address);
    let tls = match &config.wire {
        Wire::Plain => None,
        Wire::Tls(tls) => {
            let mut tls = (**tls).clone();
            tls.alpn_protocols = vec![b"h2".to_vec()];
            Some(tokio_rustls::TlsConnector::from(Arc::new(tls)))
        }
    };
    let name = ServerName::try_from(host.clone()).map_err(std::io::Error::other)?;
    Ok(
        endpoint.connect_with_connector_lazy(tower::service_fn(move |_: http::Uri| {
            let (host, tls, name) = (host.clone(), tls.clone(), name.clone());
            async move {
                let tcp = match address {
                    Some(address) => tokio::net::TcpStream::connect(address).await?,
                    None => tokio::net::TcpStream::connect((host.as_str(), port)).await?,
                };
                tcp.set_nodelay(true)?;
                let io: Box<dyn Io> = match tls {
                    None => Box::new(tcp),
                    Some(tls) => Box::new(tls.connect(name, tcp).await?),
                };
                Ok::<_, std::io::Error>(TokioIo::new(io))
            }
        })),
    )
}

trait Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin {}

impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin> Io for T {}

fn not_yet(what: &str) -> Failure {
    Failure::Denied(format!("this client does not {what} yet"))
}

impl Objects for Zonal {
    /// An object not found, or one created and given no bytes yet, is
    /// absent; a read past its end reads nothing.
    fn read(&self, key: &str, from: u64, mut into: Vec<u8>, by: Instant, done: ReadAnswer) {
        let key = key.to_owned();
        self.spawn(move |inner| async move {
            let read = async {
                let mut tries = Tries::new(&inner, by);
                loop {
                    let token = tries.token()?;
                    if let Some(answer) = tries
                        .ask(async { inner.read_stream(&key, 0, from, &mut into, token).await })
                        .await
                    {
                        return answer;
                    }
                }
            }
            .await;
            done(match read {
                Ok((object, _)) if object.size == 0 && object.finalize_time.is_none() => {
                    Ok((into, Read::Absent))
                }
                Ok((_, got)) => Ok((into, Read::Bytes(got))),
                Err(Ended::Said(status)) if status.code() == Code::NotFound => {
                    Ok((into, Read::Absent))
                }
                Err(Ended::Said(status)) if status.code() == Code::OutOfRange => {
                    Ok((into, Read::Bytes(0)))
                }
                Err(ended) => Err(ended.failure()),
            });
        });
    }

    /// Refused when the object is another writing: another generation, or
    /// this one at another length.
    fn read_if(
        &self,
        key: &str,
        from: u64,
        mut into: Vec<u8>,
        tag: ETag,
        by: Instant,
        done: ReadAnswer,
    ) {
        let Some(tag) = Tag::of(&tag) else {
            return done(Err(Failure::Refused));
        };
        let key = key.to_owned();
        self.spawn(move |inner| async move {
            // Past the tag's end nothing is asked but its description.
            let within = usize::try_from(tag.size.saturating_sub(from))
                .unwrap_or(usize::MAX)
                .min(into.len());
            let read = async {
                let mut tries = Tries::new(&inner, by);
                loop {
                    let token = tries.token()?;
                    if let Some(answer) = tries
                        .ask(async {
                            inner
                                .read_stream(&key, tag.generation, from, &mut into[..within], token)
                                .await
                        })
                        .await
                    {
                        return answer;
                    }
                }
            }
            .await;
            done(match read {
                Ok((object, got)) if Tag::described(&object) == Some(tag) => {
                    Ok((into, Read::Bytes(got)))
                }
                Ok(_) => Err(Failure::Refused),
                Err(Ended::Said(status)) if status.code() == Code::NotFound => {
                    Err(Failure::Refused)
                }
                Err(Ended::Said(status)) if status.code() == Code::OutOfRange => {
                    Err(Failure::Refused)
                }
                Err(ended) => Err(ended.failure()),
            });
        });
    }

    fn write(
        &self,
        _key: &str,
        _data: bytes::Bytes,
        _condition: Condition,
        _tried: Tried,
        _shape: Shape,
        _by: Instant,
        done: WriteAnswer,
    ) {
        done(Err(not_yet("write")));
    }

    fn append(
        &self,
        _key: &str,
        _offset: u64,
        _data: bytes::Bytes,
        _condition: Condition,
        _tried: Tried,
        _by: Instant,
        done: WriteAnswer,
    ) {
        done(Err(not_yet("append")));
    }

    /// On a finalized tag, a delete of that generation alone; on none, of
    /// whatever is there. An absent key counts as deleted.
    fn delete(&self, key: &str, tag: Option<ETag>, by: Instant, done: DeleteAnswer) {
        let generation = match tag.as_ref().map(Tag::of) {
            None => None,
            Some(Some(tag)) if tag.finalized => Some(tag.generation),
            Some(Some(_)) => return done(Err(not_yet("delete a writing not finalized"))),
            Some(None) => return done(Err(Failure::Refused)),
        };
        let key = key.to_owned();
        self.spawn(move |inner| async move {
            let deleted = async {
                let mut tries = Tries::new(&inner, by);
                loop {
                    let token = tries.token()?;
                    if let Some(answer) = tries
                        .ask(async {
                            let request = inner.sendable(
                                storage::DeleteObjectRequest {
                                    bucket: inner.bucket.clone(),
                                    object: key.clone(),
                                    if_generation_match: generation,
                                    ..storage::DeleteObjectRequest::default()
                                },
                                token.as_deref(),
                            )?;
                            inner.client.clone().delete_object(request).await
                        })
                        .await
                    {
                        return answer;
                    }
                }
            }
            .await;
            done(match deleted {
                Ok(_) => Ok(()),
                Err(Ended::Said(status)) if status.code() == Code::NotFound => Ok(()),
                Err(Ended::Said(status)) if status.code() == Code::FailedPrecondition => {
                    Err(Failure::Refused)
                }
                Err(ended) => Err(ended.failure()),
            });
        });
    }

    fn appends(&self) -> bool {
        true
    }

    fn rewrites_apart(&self) -> Option<Duration> {
        Some(REWRITES_APART)
    }

    /// By a read stream, as its writer left it: a unary read of an object
    /// being written gives it stale.
    fn head(&self, key: &str, by: Instant, done: HeadAnswer) {
        let key = key.to_owned();
        self.spawn(move |inner| async move {
            let described = async {
                let mut tries = Tries::new(&inner, by);
                loop {
                    let token = tries.token()?;
                    if let Some(answer) = tries
                        .ask(async { inner.read_stream(&key, 0, 0, &mut [], token).await })
                        .await
                    {
                        return answer;
                    }
                }
            }
            .await;
            done(match described {
                Ok((object, _)) => match Tag::described(&object) {
                    Some(tag) => Ok(Some((tag.size, Some(tag.etag())))),
                    None => Err(Failure::Gone(format!(
                        "{key}: the store described it with no crc32c"
                    ))),
                },
                Err(Ended::Said(status)) if status.code() == Code::NotFound => Ok(None),
                Err(ended) => Err(ended.failure()),
            });
        });
    }

    fn list(&self, prefix: &str, by: Instant, done: ListAnswer) {
        let prefix = prefix.to_owned();
        self.spawn(move |inner| async move {
            let listed = async {
                let mut tries = Tries::new(&inner, by);
                loop {
                    let token = tries.token()?;
                    if let Some(answer) = tries
                        .ask(async {
                            let request = inner.sendable(
                                storage::ListObjectsRequest {
                                    parent: inner.bucket.clone(),
                                    prefix: prefix.clone(),
                                    page_size: 1000,
                                    ..storage::ListObjectsRequest::default()
                                },
                                token.as_deref(),
                            )?;
                            inner.client.clone().list_objects(request).await
                        })
                        .await
                    {
                        return answer;
                    }
                }
            }
            .await;
            done(match listed {
                Ok(page) => Ok(page
                    .into_inner()
                    .objects
                    .into_iter()
                    .map(|object| object.name)
                    .collect()),
                Err(ended) => Err(ended.failure()),
            });
        });
    }
}

#[cfg(test)]
#[path = "zonal_tests.rs"]
mod tests;
