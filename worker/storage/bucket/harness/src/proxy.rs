use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body::{Body, Frame, SizeHint};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::client::conn::http1::SendRequest;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

use crate::shape::{Bucket, Shaped};
use crate::{Latency, Random, Rate, Share};

/// What the proxy does to the requests that pass it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Faults {
    pub first_byte: Latency,
    pub per_connection: Option<Rate>,
    pub in_all: Option<Rate>,
    /// Answered `503 SlowDown` by the proxy, never reaching the store.
    pub slow_down: Share,
    /// Cut with a TCP reset: after a random part of the answer's body, or
    /// before its head when it has none.
    pub reset: Share,
}

/// Where the proxy sends what it passes on: a store on plain TCP, or one
/// reached by TLS under its name, as a real endpoint is.
#[derive(Clone)]
pub enum Upstream {
    Plain(SocketAddr),
    Tls {
        at: SocketAddr,
        name: String,
        config: Arc<rustls::ClientConfig>,
    },
}

#[derive(Clone)]
pub enum Front {
    Plain,
    Tls(Arc<rustls::ServerConfig>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub connections: u64,
    pub requests: u64,
    pub slowed: u64,
    pub reset: u64,
    /// Bytes written to clients, TLS records and all.
    pub sent: u64,
}

#[derive(Default)]
pub(crate) struct Counters {
    connections: AtomicU64,
    requests: AtomicU64,
    slowed: AtomicU64,
    reset: AtomicU64,
    sent: AtomicU64,
}

impl Counters {
    pub(crate) fn sent(&self, bytes: usize) {
        self.sent
            .fetch_add(u64::try_from(bytes).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    fn bump(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) struct Shared {
    upstream: Upstream,
    front: Front,
    faults: Mutex<Faults>,
    random: Mutex<Random>,
    pub(crate) all: Mutex<Option<Bucket>>,
    pub(crate) counts: Counters,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Fate {
    Pass,
    SlowDown,
    Reset { part: f64 },
}

impl Shared {
    fn faults(&self) -> Faults {
        *locked(&self.faults)
    }

    fn draw(&self) -> (std::time::Duration, Fate) {
        let faults = self.faults();
        let mut random = locked(&self.random);
        let wait = faults.first_byte.draw(&mut random);
        let roll = random.thousandth();
        let slow = faults.slow_down.thousandths();
        let fate = match roll {
            _ if roll < slow => Fate::SlowDown,
            _ if roll < slow.saturating_add(faults.reset.thousandths()) => Fate::Reset {
                part: random.unit(),
            },
            _ => Fate::Pass,
        };
        (wait, fate)
    }
}

/// A proxy on a port of the loopback in front of `upstream`; dropping it stops
/// it.
pub struct Proxy {
    at: SocketAddr,
    shared: Arc<Shared>,
    task: JoinHandle<()>,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Proxy {
    /// # Errors
    ///
    /// When no port can be bound.
    pub async fn start(
        upstream: SocketAddr,
        front: Front,
        faults: Faults,
        seed: u64,
    ) -> io::Result<Self> {
        Self::start_to(Upstream::Plain(upstream), front, faults, seed).await
    }

    /// # Errors
    ///
    /// When no port can be bound.
    pub async fn start_to(
        upstream: Upstream,
        front: Front,
        faults: Faults,
        seed: u64,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let at = listener.local_addr()?;
        let shared = Arc::new(Shared {
            upstream,
            front,
            faults: Mutex::new(faults),
            random: Mutex::new(Random(seed)),
            all: Mutex::new(faults.in_all.map(Bucket::new)),
            counts: Counters::default(),
        });
        let accepting = Arc::clone(&shared);
        let task = tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    continue;
                };
                tokio::spawn(carry(Arc::clone(&accepting), socket));
            }
        });
        Ok(Self { at, shared, task })
    }

    #[must_use]
    pub const fn at(&self) -> SocketAddr {
        self.at
    }

    /// New faults for the requests from now on; a connection keeps the cap it
    /// was opened with.
    pub fn set(&self, faults: Faults) {
        *locked(&self.shared.faults) = faults;
        *locked(&self.shared.all) = faults.in_all.map(Bucket::new);
    }

    #[must_use]
    pub fn counts(&self) -> Counts {
        let counts = &self.shared.counts;
        Counts {
            connections: counts.connections.load(Ordering::Relaxed),
            requests: counts.requests.load(Ordering::Relaxed),
            slowed: counts.slowed.load(Ordering::Relaxed),
            reset: counts.reset.load(Ordering::Relaxed),
            sent: counts.sent.load(Ordering::Relaxed),
        }
    }
}

async fn carry(shared: Arc<Shared>, socket: TcpStream) {
    Counters::bump(&shared.counts.connections);
    let _ = socket.set_nodelay(true);
    if let Err(error) = socket.set_zero_linger() {
        tracing::debug!(%error, "a connection cannot be reset on purpose");
    }
    let own = shared.faults().per_connection.map(Bucket::new);
    let shaped = Shaped::new(socket, own, Arc::clone(&shared));
    match shared.front.clone() {
        Front::Plain => serve(shared, shaped).await,
        Front::Tls(config) => match TlsAcceptor::from(config).accept(shaped).await {
            Ok(stream) => serve(shared, stream).await,
            Err(error) => tracing::debug!(%error, "a TLS handshake failed"),
        },
    }
}

async fn serve<S>(shared: Arc<Shared>, stream: S)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let upstream = Arc::new(tokio::sync::Mutex::new(None));
    let service =
        service_fn(move |request| answer(Arc::clone(&shared), Arc::clone(&upstream), request));
    let served = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .await;
    if let Err(error) = served {
        tracing::debug!(%error, "a proxied connection ended");
    }
}

type Held = Arc<tokio::sync::Mutex<Option<SendRequest<Incoming>>>>;

const SLOW_DOWN: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Error><Code>SlowDown</Code><Message>Please reduce your request rate.</Message></Error>"#;

async fn answer(
    shared: Arc<Shared>,
    upstream: Held,
    request: Request<Incoming>,
) -> Result<Response<Answer>, Cut> {
    Counters::bump(&shared.counts.requests);
    let (wait, fate) = shared.draw();
    tokio::time::sleep(wait).await;
    if let Fate::SlowDown = fate {
        Counters::bump(&shared.counts.slowed);
        return Response::builder()
            .status(StatusCode::SERVICE_UNAVAILABLE)
            .header(http::header::CONTENT_TYPE, "application/xml")
            .body(Answer::Made(Full::new(Bytes::from_static(
                SLOW_DOWN.as_bytes(),
            ))))
            .map_err(|_| Cut::OnPurpose);
    }
    let response = {
        let mut held = upstream.lock().await;
        let send = match held.take() {
            Some(send) if !send.is_closed() => send,
            _ => open(&shared.upstream).await?,
        };
        let send = held.insert(send);
        send.ready().await.map_err(Cut::Upstream)?;
        send.send_request(request).await.map_err(Cut::Upstream)?
    };
    let (parts, body) = response.into_parts();
    let left = match fate {
        Fate::Reset { part } => {
            Counters::bump(&shared.counts.reset);
            let size = body.size_hint().exact().unwrap_or(0);
            if size == 0 {
                return Err(Cut::OnPurpose);
            }
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss,
                reason = "a part of a size far below 2^53"
            )]
            Some((size as f64 * part) as u64)
        }
        Fate::Pass | Fate::SlowDown => None,
    };
    Ok(Response::from_parts(parts, Answer::Carried { body, left }))
}

async fn open(upstream: &Upstream) -> Result<SendRequest<Incoming>, Cut> {
    let at = match upstream {
        Upstream::Plain(at) | Upstream::Tls { at, .. } => *at,
    };
    let stream = TcpStream::connect(at).await.map_err(Cut::Reach)?;
    let _ = stream.set_nodelay(true);
    match upstream {
        Upstream::Plain(_) => handshake(stream).await,
        Upstream::Tls { name, config, .. } => {
            let name = rustls::pki_types::ServerName::try_from(name.clone())
                .map_err(|error| Cut::Reach(io::Error::other(error.to_string())))?;
            let stream = tokio_rustls::TlsConnector::from(Arc::clone(config))
                .connect(name, stream)
                .await
                .map_err(Cut::Reach)?;
            handshake(stream).await
        }
    }
}

async fn handshake<S>(stream: S) -> Result<SendRequest<Incoming>, Cut>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (send, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(Cut::Upstream)?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    Ok(send)
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Cut {
    #[error("cut on purpose")]
    OnPurpose,
    #[error("the store is out of reach: {0}")]
    Reach(io::Error),
    #[error("the store's connection failed: {0}")]
    Upstream(hyper::Error),
}

pub(crate) enum Answer {
    Made(Full<Bytes>),
    /// The store's answer; `left` is how much of it passes before the cut.
    Carried {
        body: Incoming,
        left: Option<u64>,
    },
}

impl Body for Answer {
    type Data = Bytes;
    type Error = Cut;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Cut>>> {
        match self.get_mut() {
            Self::Made(full) => Pin::new(full)
                .poll_frame(cx)
                .map_err(|never| match never {}),
            Self::Carried { left: Some(0), .. } => Poll::Ready(Some(Err(Cut::OnPurpose))),
            Self::Carried { body, left } => {
                let frame = match Pin::new(body).poll_frame(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(None) => return Poll::Ready(None),
                    Poll::Ready(Some(Err(error))) => {
                        return Poll::Ready(Some(Err(Cut::Upstream(error))));
                    }
                    Poll::Ready(Some(Ok(frame))) => frame,
                };
                let Some(more) = left.as_mut() else {
                    return Poll::Ready(Some(Ok(frame)));
                };
                let frame = match frame.into_data() {
                    Ok(mut data) => {
                        let room = usize::try_from(*more).unwrap_or(usize::MAX);
                        data.truncate(room);
                        *more -= u64::try_from(data.len()).unwrap_or(*more);
                        Frame::data(data)
                    }
                    Err(other) => other,
                };
                Poll::Ready(Some(Ok(frame)))
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            Self::Made(full) => full.is_end_stream(),
            Self::Carried { left: Some(0), .. } => false,
            Self::Carried { body, .. } => body.is_end_stream(),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            Self::Made(full) => full.size_hint(),
            Self::Carried { body, .. } => body.size_hint(),
        }
    }
}
