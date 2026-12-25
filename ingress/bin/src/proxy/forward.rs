use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use http::header::{self, HeaderMap, HeaderName, HeaderValue};
use http::{Request, Response, StatusCode, Uri, Version};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::client::legacy::Client;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use super::control::{self, Controls};
use super::machine::{self, Preface, Unanswered, Unreachable};
use super::standing::{Holds, Standing};
use super::wake::Wakes;
use crate::state::{DnsName, Learned};

type Body = BoxBody<Bytes, hyper::Error>;

/// How much a caller may send on one stream, and on the whole connection,
/// before the node says it has taken it: large from the first byte, so that a
/// connection over a long way does not crawl while windows grow.
const STREAM_WINDOW: u32 = 8 << 20;
const CONNECTION_WINDOW: u32 = 16 << 20;

const CONSOLES: &str = "consoles";

const X_FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");
const X_FORWARDED_PROTO: HeaderName = HeaderName::from_static("x-forwarded-proto");
const X_FORWARDED_HOST: HeaderName = HeaderName::from_static("x-forwarded-host");
const KEEP_ALIVE: HeaderName = HeaderName::from_static("keep-alive");
const PROXY_CONNECTION: HeaderName = HeaderName::from_static("proxy-connection");
const HOP_BY_HOP: [HeaderName; 6] = [
    header::CONNECTION,
    KEEP_ALIVE,
    PROXY_CONNECTION,
    header::TE,
    header::TRAILER,
    header::TRANSFER_ENCODING,
];

pub enum Upstream {
    Machine { standing: Standing, wakes: Wakes },
    Console(Controls),
}

pub struct Forwarding {
    learned: Learned,
    to: Upstream,
    caller: IpAddr,
    name: DnsName,
    client: Client<Connector, Incoming>,
}

#[derive(Clone)]
struct Connector {
    preface: Preface,
    controls: Option<Controls>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Upgrading {
    No,
    Yes,
}

impl Forwarding {
    pub fn new(
        learned: Learned,
        to: Upstream,
        preface: Preface,
        caller: IpAddr,
        name: DnsName,
    ) -> Self {
        let controls = match &to {
            Upstream::Machine { .. } => None,
            Upstream::Console(controls) => Some(controls.clone()),
        };
        let client = Client::builder(TokioExecutor::new())
            .pool_timer(TokioTimer::new())
            .build(Connector { preface, controls });
        Self {
            learned,
            to,
            caller: caller.to_canonical(),
            name,
            client,
        }
    }

    async fn pass(&self, mut request: Request<Incoming>) -> Response<Body> {
        let (at, held) = match &self.to {
            Upstream::Machine { standing, wakes } => {
                let current = match standing.now() {
                    Ok(current) => current,
                    Err(lost) => {
                        tracing::debug!(reason = %lost, "a request came as its connection ended");
                        return unanswered(Gone::Nowhere);
                    }
                };
                match wakes.reach(&self.learned, current.host()).await {
                    Ok(at) => (
                        at.to_string(),
                        Some((standing.clone(), Holds::Target(current.host().to.clone()))),
                    ),
                    Err(unreachable) => return unanswered(Gone::from(&unreachable)),
                }
            }
            Upstream::Console(_) => (CONSOLES.to_owned(), None),
        };
        let upgrading = upgrading(&request);
        let downstream = match upgrading {
            Upgrading::Yes => Some(hyper::upgrade::on(&mut request)),
            Upgrading::No => None,
        };
        let (mut parts, body) = request.into_parts();
        let host = parts
            .headers
            .get(header::HOST)
            .cloned()
            .or_else(|| {
                parts
                    .uri
                    .authority()
                    .and_then(|authority| HeaderValue::from_str(authority.as_str()).ok())
            })
            .or_else(|| HeaderValue::from_str(self.name.as_str()).ok());
        strip(&mut parts.headers, upgrading);
        if let Some(host) = host {
            parts.headers.insert(header::HOST, host.clone());
            parts.headers.insert(X_FORWARDED_HOST, host);
        }
        let caller = self.caller.to_string();
        let forwarded_for = match parts.headers.get(X_FORWARDED_FOR).map(HeaderValue::to_str) {
            Some(Ok(earlier)) => format!("{earlier}, {caller}"),
            Some(Err(_)) | None => caller,
        };
        if let Ok(forwarded_for) = HeaderValue::from_str(&forwarded_for) {
            parts.headers.insert(X_FORWARDED_FOR, forwarded_for);
        }
        parts
            .headers
            .insert(X_FORWARDED_PROTO, HeaderValue::from_static("https"));
        parts.uri = upstream(&at, &parts.uri);
        parts.version = Version::HTTP_11;
        let mut response = match self.client.request(Request::from_parts(parts, body)).await {
            Ok(response) => response,
            Err(error) => {
                tracing::debug!(error = ?anyhow::Error::from(error), %at, "a request was not answered");
                return unanswered(match self.to {
                    Upstream::Machine { .. } => Gone::Silent,
                    Upstream::Console(_) => Gone::NoConsole,
                });
            }
        };
        match (downstream, response.status()) {
            (Some(downstream), StatusCode::SWITCHING_PROTOCOLS) => {
                let upstream = hyper::upgrade::on(&mut response);
                tokio::spawn(join(downstream, upstream, held));
            }
            _ => strip(response.headers_mut(), Upgrading::No),
        }
        response.map(BodyExt::boxed)
    }
}

pub async fn serve<S>(outside: S, forwarding: Forwarding)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let standing = match &forwarding.to {
        Upstream::Machine { standing, .. } => Some(standing.clone()),
        Upstream::Console(_) => None,
    };
    let forwarding = Arc::new(forwarding);
    let service = hyper::service::service_fn(move |request| {
        let forwarding = Arc::clone(&forwarding);
        async move {
            let started = std::time::Instant::now();
            let upstream = match forwarding.to {
                Upstream::Machine { .. } => crate::metered::UpstreamKind::Machine,
                Upstream::Console(_) => crate::metered::UpstreamKind::Console,
            };
            let response = forwarding.pass(request).await;
            crate::metered::http_forwarded(upstream, response.status().as_u16(), started);
            Ok::<_, Infallible>(response)
        }
    });
    let mut server = auto::Builder::new(TokioExecutor::new());
    server
        .http2()
        .initial_stream_window_size(STREAM_WINDOW)
        .initial_connection_window_size(CONNECTION_WINDOW);
    let serving = server.serve_connection_with_upgrades(TokioIo::new(outside), service);
    tokio::select! {
        biased;
        lost = lost(standing.as_ref(), Holds::Host) => {
            tracing::info!(reason = %lost, "ending the connection");
        }
        served = serving => if let Err(error) = served {
            tracing::debug!(error = %error, "an https connection ended");
        },
    }
}

fn upgrading(request: &Request<Incoming>) -> Upgrading {
    if request.version() == Version::HTTP_11 && request.headers().contains_key(header::UPGRADE) {
        Upgrading::Yes
    } else {
        Upgrading::No
    }
}

fn strip(headers: &mut HeaderMap, upgrading: Upgrading) {
    let named: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect();
    let keep = match upgrading {
        Upgrading::Yes => [header::CONNECTION, header::UPGRADE].as_slice(),
        Upgrading::No => [].as_slice(),
    };
    for name in named
        .into_iter()
        .chain(HOP_BY_HOP)
        .chain([header::UPGRADE])
        .filter(|name| !keep.contains(name))
    {
        headers.remove(name);
    }
}

fn upstream(at: &str, uri: &Uri) -> Uri {
    let path = uri
        .path_and_query()
        .map_or("/", http::uri::PathAndQuery::as_str);
    Uri::builder()
        .scheme("http")
        .authority(at)
        .path_and_query(path)
        .build()
        .unwrap_or_else(|_| Uri::from_static("/"))
}

async fn lost(standing: Option<&Standing>, holds: Holds) -> super::standing::Lost {
    match standing {
        Some(standing) => standing.lost(holds).await,
        None => std::future::pending().await,
    }
}

async fn join(
    downstream: hyper::upgrade::OnUpgrade,
    upstream: hyper::upgrade::OnUpgrade,
    held: Option<(Standing, Holds)>,
) {
    let (outside, machine) = match tokio::try_join!(downstream, upstream) {
        Ok(both) => both,
        Err(error) => {
            tracing::debug!(%error, "an upgrade did not happen");
            return;
        }
    };
    let mut outside = TokioIo::new(outside);
    let mut machine = TokioIo::new(machine);
    let copied = tokio::io::copy_bidirectional_with_sizes(
        &mut outside,
        &mut machine,
        super::BUFFER,
        super::BUFFER,
    );
    let (standing, holds) = match held {
        Some((standing, holds)) => (Some(standing), holds),
        None => (None, Holds::Host),
    };
    tokio::select! {
        biased;
        lost = lost(standing.as_ref(), holds) => {
            tracing::info!(reason = %lost, "ending an upgraded connection");
        }
        copied = copied => if let Err(error) = copied {
            tracing::debug!(%error, "an upgraded connection broke");
        },
    }
}

#[derive(Debug, Clone, Copy)]
enum Gone {
    Stopped,
    Nowhere,
    Silent,
    NoConsole,
}

impl From<&Unreachable> for Gone {
    fn from(unreachable: &Unreachable) -> Self {
        match unreachable {
            Unreachable::NotRunning { .. } => Self::Stopped,
            Unreachable::Unknown(_) | Unreachable::NoAddress(_) => Self::Nowhere,
            Unreachable::Nothing => Self::Silent,
        }
    }
}

fn unanswered(gone: Gone) -> Response<Body> {
    let words = match gone {
        Gone::Stopped => "the machine is not running\n",
        Gone::Nowhere => "the machine cannot be reached\n",
        Gone::Silent => "the machine does not answer\n",
        Gone::NoConsole => "the console cannot be reached\n",
    };
    let mut response = Response::new(
        Full::new(Bytes::from_static(words.as_bytes()))
            .map_err(|never| match never {})
            .boxed(),
    );
    *response.status_mut() = match gone {
        Gone::Stopped | Gone::Nowhere | Gone::Silent => StatusCode::BAD_GATEWAY,
        Gone::NoConsole => StatusCode::SERVICE_UNAVAILABLE,
    };
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

impl tower::Service<Uri> for Connector {
    type Response = TokioIo<TcpStream>;
    type Error = Unanswered;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Unanswered>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Unanswered>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let preface = self.preface;
        if let Some(controls) = self.controls.clone() {
            return Box::pin(
                async move { controls.dial(control::CONSOLE).await.map(TokioIo::new) },
            );
        }
        Box::pin(async move {
            let at = uri
                .authority()
                .map(|authority| authority.as_str().to_owned())
                .ok_or_else(|| {
                    Unanswered::Refused(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "no address to dial",
                    ))
                })?;
            machine::dial(at, preface).await.map(TokioIo::new)
        })
    }
}
