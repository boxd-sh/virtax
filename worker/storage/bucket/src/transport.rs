use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::client::conn::http1::{self, SendRequest};
use hyper_util::rt::TokioIo;
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

use crate::{Deadlines, Error, Phase};

/// How the endpoint is reached: plain TCP (a local store, the tests) or TLS.
#[derive(Clone)]
pub enum Wire {
    Plain,
    Tls(Arc<ClientConfig>),
}

impl std::fmt::Debug for Wire {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Plain => f.write_str("Plain"),
            Self::Tls(_) => f.write_str("Tls"),
        }
    }
}

pub(crate) struct Connection {
    send: SendRequest<Full<Bytes>>,
    /// Requests it answered whole before this one; 0 on a new connection.
    pub(crate) served: u32,
    /// When it was last given back to wait idle.
    pub(crate) idle_since: Option<std::time::Instant>,
}

impl Connection {
    pub(crate) fn is_open(&self) -> bool {
        !self.send.is_closed()
    }
}

/// Idle connections kept warm, and every address the endpoint's name gives,
/// taken in turn when a new one is opened.
pub(crate) struct Pool {
    pub(crate) traffic: Counted,
    host: String,
    port: u16,
    wire: Wire,
    deadlines: Deadlines,
    idle: Mutex<Vec<Connection>>,
    addresses: Mutex<Addresses>,
}

#[derive(Default)]
struct Addresses {
    fixed: Option<SocketAddr>,
    known: Vec<SocketAddr>,
    next: usize,
    resolved: Option<Instant>,
}

const MOST_IDLE: usize = 1024;

/// What a client has asked of the store, and the bytes of the bodies it sent
/// and read.
#[derive(Default)]
pub(crate) struct Counted {
    pub(crate) requests: std::sync::atomic::AtomicU64,
    pub(crate) sent: std::sync::atomic::AtomicU64,
    pub(crate) received: std::sync::atomic::AtomicU64,
    /// Connections opened: a new one for each that was not given back.
    pub(crate) opened: std::sync::atomic::AtomicU64,
}

impl Counted {
    pub(crate) fn add(counter: &std::sync::atomic::AtomicU64, by: usize) {
        counter.fetch_add(
            u64::try_from(by).unwrap_or(u64::MAX),
            std::sync::atomic::Ordering::Relaxed,
        );
    }
}
/// A store's name may give other addresses as it grows; new connections follow.
const RESOLVE_AGAIN: Duration = Duration::from_secs(60);

impl Pool {
    pub(crate) fn new(
        host: String,
        address: Option<SocketAddr>,
        port: u16,
        wire: Wire,
        deadlines: Deadlines,
    ) -> Self {
        Self {
            traffic: Counted::default(),
            host,
            port,
            wire,
            deadlines,
            idle: Mutex::new(Vec::new()),
            addresses: Mutex::new(Addresses {
                fixed: address,
                ..Addresses::default()
            }),
        }
    }

    fn idle(&self) -> std::sync::MutexGuard<'_, Vec<Connection>> {
        self.idle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) async fn take(&self, tls_name: &str) -> Result<Connection, Error> {
        loop {
            let found = self.idle().pop();
            match found {
                Some(connection) if connection.is_open() => return Ok(connection),
                Some(_) => {}
                None => break,
            }
        }
        self.open(tls_name).await
    }

    pub(crate) fn give(&self, mut connection: Connection) {
        connection.served = connection.served.saturating_add(1);
        connection.idle_since = Some(std::time::Instant::now());
        if connection.is_open() {
            let mut idle = self.idle();
            if idle.len() < MOST_IDLE {
                idle.push(connection);
            }
        }
    }

    /// `count` new connections opened at once, over every address in turn,
    /// kept idle; how many opened.
    pub(crate) async fn warm(&self, tls_name: &str, count: usize) -> usize {
        let opened = futures_util::future::join_all((0..count).map(|_| self.open(tls_name))).await;
        let mut kept = 0;
        for connection in opened.into_iter().flatten() {
            self.give(connection);
            kept += 1;
        }
        kept
    }

    pub(crate) fn idle_count(&self) -> usize {
        self.idle().len()
    }

    async fn address(&self) -> Result<SocketAddr, Error> {
        let known = {
            let mut addresses = self
                .addresses
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(fixed) = addresses.fixed {
                return Ok(fixed);
            }
            let fresh = addresses
                .resolved
                .is_some_and(|at| at.elapsed() < RESOLVE_AGAIN);
            (fresh && !addresses.known.is_empty()).then(|| {
                let at = addresses.known[addresses.next % addresses.known.len()];
                addresses.next = addresses.next.wrapping_add(1);
                at
            })
        };
        if let Some(at) = known {
            return Ok(at);
        }
        let found: Vec<SocketAddr> = timeout(
            self.deadlines.connect,
            tokio::net::lookup_host((self.host.as_str(), self.port)),
        )
        .await
        .map_err(|_| Error::Timeout(Phase::Connect))?
        .map_err(Error::Connect)?
        .collect();
        let first = *found.first().ok_or_else(|| {
            Error::Connect(io::Error::other("the endpoint's name gives no address"))
        })?;
        let mut addresses = self
            .addresses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        addresses.known = found;
        addresses.next = 1;
        addresses.resolved = Some(Instant::now());
        Ok(first)
    }

    async fn open(&self, tls_name: &str) -> Result<Connection, Error> {
        Counted::add(&self.traffic.opened, 1);
        let at = self.address().await?;
        let stream = timeout(self.deadlines.connect, TcpStream::connect(at))
            .await
            .map_err(|_| Error::Timeout(Phase::Connect))?
            .map_err(Error::Connect)?;
        stream.set_nodelay(true).map_err(Error::Connect)?;
        match &self.wire {
            Wire::Plain => handshake(stream).await,
            Wire::Tls(config) => {
                let name = ServerName::try_from(tls_name.to_owned()).map_err(|_| {
                    Error::Connect(io::Error::other("the endpoint's name is not a TLS name"))
                })?;
                let stream = timeout(
                    self.deadlines.connect,
                    TlsConnector::from(Arc::clone(config)).connect(name, stream),
                )
                .await
                .map_err(|_| Error::Timeout(Phase::Connect))?
                .map_err(Error::Connect)?;
                handshake(stream).await
            }
        }
    }
}

async fn handshake<S>(stream: S) -> Result<Connection, Error>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (send, connection) = http1::Builder::new()
        .handshake(TokioIo::new(stream))
        .await
        .map_err(Error::Transport)?;
    tokio::spawn(async move {
        if let Err(error) = connection.await {
            tracing::debug!(%error, "a connection to the store ended");
        }
    });
    Ok(Connection {
        send,
        served: 0,
        idle_since: None,
    })
}

/// Sends a request and waits at most the first-byte deadline for its answer's head.
pub(crate) async fn exchange(
    connection: &mut Connection,
    request: http::Request<Full<Bytes>>,
    first_byte: Duration,
) -> Result<http::Response<Incoming>, Error> {
    timeout(first_byte, async {
        connection.send.ready().await.map_err(Error::Transport)?;
        connection
            .send
            .send_request(request)
            .await
            .map_err(Error::Transport)
    })
    .await
    .map_err(|_| Error::Timeout(Phase::FirstByte))?
}
