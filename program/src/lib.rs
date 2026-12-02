use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hyper_util::rt::TokioIo;
use tokio::net::{TcpListener, UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio_stream::StreamExt as _;
use tokio_stream::wrappers::{TcpListenerStream, UnixListenerStream};
use tokio_util::sync::CancellationToken;
use tonic::transport::server::Router;
use tonic::transport::{Channel, Endpoint, Server, Uri};
use tracing_subscriber::EnvFilter;

pub const BUILD: &str = env!("VIRTAX_PROGRAM_BUILD");

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TraceContext {
    pub traceparent: String,
    pub tracestate: Option<String>,
}

const GRACE: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot listen on {at}")]
    Listen {
        at: String,
        #[source]
        source: io::Error,
    },
    #[error("cannot serve on {at}")]
    Serve {
        at: String,
        #[source]
        source: tonic::transport::Error,
    },
    #[error("cannot wait for signals")]
    Signals(#[source] io::Error),
    #[error("not a valid address: {0}")]
    Address(String),
}

pub fn logs() {
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_env_filter(
            EnvFilter::try_from_env("VIRTAX_LOG").unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
}

pub fn stop_on_signals() -> Result<CancellationToken, Error> {
    let mut terminate = signal(SignalKind::terminate()).map_err(Error::Signals)?;
    let mut interrupt = signal(SignalKind::interrupt()).map_err(Error::Signals)?;
    let stop = CancellationToken::new();
    let stopping = stop.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
        tracing::info!("stopping");
        stopping.cancel();
    });
    Ok(stop)
}

pub async fn serve_tcp(
    router: Router,
    at: SocketAddr,
    stop: CancellationToken,
) -> Result<(), Error> {
    serve_tcp_within(router, at, stop, GRACE).await
}

/// Serves until `stop`, then gives the calls still open `grace` to end
/// before it closes them.
pub async fn serve_tcp_within(
    router: Router,
    at: SocketAddr,
    stop: CancellationToken,
    grace: Duration,
) -> Result<(), Error> {
    let listener = TcpListener::bind(at)
        .await
        .map_err(|source| Error::Listen {
            at: at.to_string(),
            source,
        })?;
    tracing::info!(%at, "listening");
    // Every answer's trailers go out at once: with Nagle's algorithm on, a unary answer's trailers wait for the
    // caller's delayed acknowledgement of its data, some 40 ms on every call.
    let accepted = TcpListenerStream::new(listener).map(|stream| {
        stream.and_then(|stream| {
            stream.set_nodelay(true)?;
            Ok(stream)
        })
    });
    let served = router.serve_with_incoming_shutdown(accepted, stop.clone().cancelled_owned());
    within_grace(served, &stop, grace)
        .await
        .map_err(|source| Error::Serve {
            at: at.to_string(),
            source,
        })
}

pub async fn serve_unix(router: Router, at: &Path, stop: CancellationToken) -> Result<(), Error> {
    let listener = bind_unix(at).map_err(|source| Error::Listen {
        at: at.display().to_string(),
        source,
    })?;
    tracing::info!(at = %at.display(), "listening");
    let served = router.serve_with_incoming_shutdown(
        UnixListenerStream::new(listener),
        stop.clone().cancelled_owned(),
    );
    let served = within_grace(served, &stop, GRACE).await;
    if let Err(error) = std::fs::remove_file(at) {
        tracing::warn!(at = %at.display(), %error, "cannot remove socket");
    }
    served.map_err(|source| Error::Serve {
        at: at.display().to_string(),
        source,
    })
}

async fn within_grace<T>(
    served: impl Future<Output = Result<(), T>>,
    stop: &CancellationToken,
    grace: Duration,
) -> Result<(), T> {
    let deadline = async {
        stop.cancelled().await;
        tokio::time::sleep(grace).await;
        tracing::warn!("connections still open after the grace period; closing them");
    };
    tokio::select! {
        served = served => served,
        () = deadline => Ok(()),
    }
}

fn bind_unix(at: &Path) -> io::Result<UnixListener> {
    if let Some(parent) = at.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match UnixListener::bind(at) {
        Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
            if std::os::unix::net::UnixStream::connect(at).is_ok() {
                return Err(error);
            }
            std::fs::remove_file(at)?;
            UnixListener::bind(at)
        }
        bound => bound,
    }
}

pub const STREAM_WINDOW: u32 = 8 << 20;
pub const CONNECTION_WINDOW: u32 = 16 << 20;

pub fn server() -> Server {
    Server::builder()
        .initial_stream_window_size(Some(STREAM_WINDOW))
        .initial_connection_window_size(Some(CONNECTION_WINDOW))
}

pub fn wide(endpoint: Endpoint) -> Endpoint {
    endpoint
        .initial_stream_window_size(Some(STREAM_WINDOW))
        .initial_connection_window_size(Some(CONNECTION_WINDOW))
}

pub fn tcp_channel(host: &str, port: u16) -> Result<Channel, Error> {
    let uri = format!("http://{}:{port}", bracketed(host));
    Endpoint::from_shared(uri.clone())
        .map(|endpoint| wide(endpoint).connect_lazy())
        .map_err(|_| Error::Address(uri))
}

fn bracketed(host: &str) -> String {
    match host.parse::<std::net::Ipv6Addr>() {
        Ok(_) => format!("[{host}]"),
        Err(_) => host.to_owned(),
    }
}

pub fn unix_channel(at: impl Into<PathBuf>) -> Channel {
    let at = at.into();
    Endpoint::from_static("http://localhost").connect_with_connector_lazy(tower::service_fn(
        move |_: Uri| {
            let at = at.clone();
            async move { UnixStream::connect(at).await.map(TokioIo::new) }
        },
    ))
}

#[derive(Clone, PartialEq, prost::Message)]
struct Any {
    #[prost(string, tag = "1")]
    type_url: String,
    #[prost(bytes = "vec", tag = "2")]
    value: Vec<u8>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct RpcStatus {
    #[prost(int32, tag = "1")]
    code: i32,
    #[prost(string, tag = "2")]
    message: String,
    #[prost(message, repeated, tag = "3")]
    details: Vec<Any>,
}

pub fn failure(
    code: tonic::Code,
    reason: impl std::fmt::Display,
    name: &str,
    detail: &impl prost::Message,
) -> tonic::Status {
    let message = reason.to_string();
    let details = prost::Message::encode_to_vec(&RpcStatus {
        code: code as i32,
        message: message.clone(),
        details: vec![Any {
            type_url: format!("type.googleapis.com/{name}"),
            value: detail.encode_to_vec(),
        }],
    });
    tonic::Status::with_details(code, message, details.into())
}

pub fn failure_detail<T: prost::Message + Default>(
    status: &tonic::Status,
    name: &str,
) -> Option<T> {
    let decoded = <RpcStatus as prost::Message>::decode(status.details()).ok()?;
    let wanted = format!("type.googleapis.com/{name}");
    decoded
        .details
        .into_iter()
        .find(|detail| detail.type_url == wanted)
        .and_then(|detail| T::decode(detail.value.as_slice()).ok())
}

#[cfg(any(feature = "config", feature = "otel-vmm"))]
pub mod telemetry;

#[cfg(feature = "testing")]
pub mod testing;
