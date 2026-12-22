//! Connections to the endpoint, HTTP/2 each: a store holds one connection
//! to about 100 streams at once and makes the rest wait without a word [T6],
//! so a connection is given at most [`STREAMS`], and another is opened once
//! every one has that many. Reads and writes go on connections apart, so
//! that kept write streams never fill a read's connection, nor a long read
//! hold a tail's flow-control window.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tonic::transport::{Channel, Endpoint};

use super::Config;
use crate::google::storage::v2::storage_client::StorageClient;
use crate::transport::Wire;

/// The most streams given one connection.
pub(super) const STREAMS: usize = 90;

/// How a connection is made.
pub(super) struct Connect {
    endpoint: Endpoint,
    host: String,
    port: u16,
    address: Option<std::net::SocketAddr>,
    tls: Option<tokio_rustls::TlsConnector>,
    name: ServerName<'static>,
}

trait Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin {}

impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin> Io for T {}

impl Connect {
    /// # Errors
    ///
    /// When the endpoint cannot be named.
    pub(super) fn new(config: &Config) -> Result<Self, std::io::Error> {
        // The connection is this client's own, its TLS made by the connector
        // below, never tonic's: tonic is given an http URI to connect to, so
        // that it never does TLS of its own, whatever features of it a build
        // turns on (with any of its TLS features, an https URI it was given
        // no TLS for is refused: "Connecting to HTTPS without TLS enabled").
        // What the requests say is the origin, https over TLS.
        let (host, port) = (&config.host, config.port);
        let endpoint = Endpoint::from_shared(format!("http://{host}:{port}"))
            .map_err(std::io::Error::other)?;
        let endpoint = match config.wire {
            Wire::Plain => endpoint,
            Wire::Tls(_) => endpoint.origin(
                format!("https://{host}:{port}")
                    .parse()
                    .map_err(std::io::Error::other)?,
            ),
        };
        let endpoint = endpoint
            // A ping no more than once in five minutes, and none on an idle
            // connection: a gRPC server holds a client to that and answers
            // more with GOAWAY ENHANCE_YOUR_CALM ("too_many_pings"). A dead
            // path is found by each try's own deadlines.
            .http2_keep_alive_interval(Duration::from_secs(300))
            .keep_alive_timeout(Duration::from_secs(20))
            .keep_alive_while_idle(false)
            .tcp_nodelay(true)
            .connect_timeout(Duration::from_secs(5));
        let tls = match &config.wire {
            Wire::Plain => None,
            Wire::Tls(tls) => {
                let mut tls = (**tls).clone();
                tls.alpn_protocols = vec![b"h2".to_vec()];
                Some(tokio_rustls::TlsConnector::from(Arc::new(tls)))
            }
        };
        Ok(Self {
            endpoint,
            host: config.host.clone(),
            port: config.port,
            address: config.address,
            tls,
            name: ServerName::try_from(config.host.clone()).map_err(std::io::Error::other)?,
        })
    }

    /// A connection made at its first stream; on the runtime of the caller.
    pub(super) fn channel(&self) -> Channel {
        let (host, port, address) = (self.host.clone(), self.port, self.address);
        let (tls, name) = (self.tls.clone(), self.name.clone());
        self.endpoint
            .connect_with_connector_lazy(tower::service_fn(move |_: http::Uri| {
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
            }))
    }
}

/// A stream's place on its connection, given back when dropped.
pub(super) struct Busy(Arc<AtomicUsize>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Lane {
    client: StorageClient<Channel>,
    busy: Arc<AtomicUsize>,
}

/// The connections of one kind of call.
pub(super) struct Lanes {
    connect: Arc<Connect>,
    lanes: Mutex<Vec<Lane>>,
    opened: Arc<AtomicU64>,
}

impl Lanes {
    pub(super) fn new(connect: Arc<Connect>, opened: Arc<AtomicU64>) -> Self {
        Self {
            connect,
            lanes: Mutex::new(Vec::new()),
            opened,
        }
    }

    /// The client of the least busy connection with room for a stream, a
    /// new one if none has room, and the stream's place on it.
    pub(super) fn take(&self) -> (StorageClient<Channel>, Busy) {
        let mut lanes = self.lanes.lock().unwrap_or_else(PoisonError::into_inner);
        let least = lanes
            .iter()
            .enumerate()
            .map(|(at, lane)| (at, lane.busy.load(Ordering::Acquire)))
            .filter(|(_, busy)| *busy < STREAMS)
            .min_by_key(|(_, busy)| *busy)
            .map(|(at, _)| at);
        let at = match least {
            Some(at) => at,
            None => {
                self.opened.fetch_add(1, Ordering::Relaxed);
                lanes.push(Lane {
                    client: StorageClient::new(self.connect.channel())
                        .max_decoding_message_size(usize::MAX)
                        .max_encoding_message_size(usize::MAX),
                    busy: Arc::new(AtomicUsize::new(0)),
                });
                lanes.len() - 1
            }
        };
        let lane = &lanes[at];
        lane.busy.fetch_add(1, Ordering::AcqRel);
        (lane.client.clone(), Busy(Arc::clone(&lane.busy)))
    }

    /// How many connections it has.
    #[cfg(test)]
    pub(super) fn count(&self) -> usize {
        self.lanes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}
