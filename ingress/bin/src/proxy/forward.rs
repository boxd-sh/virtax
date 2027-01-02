use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use http::header::{self, HeaderMap, HeaderName, HeaderValue};
use http::uri::Authority;
use http::{Request, Response, StatusCode, Uri, Version};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::client::legacy::Client;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use super::control::{self, Controls};
use super::machine::{self, Preface, Unanswered, Unreachable};
use super::standing::{Current, Holds, OwnStanding, Standing};
use super::wake::Wakes;
use crate::state::{DnsName, Learned, Served};

type Body = UnsyncBoxBody<Bytes, Failed>;

/// Why a response's body ended before its machine had sent all of it.
type Failed = Box<dyn std::error::Error + Send + Sync>;

/// How much a caller may send on one stream, and on the whole connection,
/// before the node says it has taken it: large from the first byte, so that a
/// connection over a long way does not crawl while windows grow.
const STREAM_WINDOW: u32 = 8 << 20;
const CONNECTION_WINDOW: u32 = 16 << 20;

const CONSOLES: &str = "consoles";

const X_FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");
const X_FORWARDED_PROTO: HeaderName = HeaderName::from_static("x-forwarded-proto");
const X_FORWARDED_HOST: HeaderName = HeaderName::from_static("x-forwarded-host");
/// The browser this node says a request to the console is from, and what
/// it says of it: the console hands both on to a control node, which
/// believes the browser by them alone.
const BROWSER: HeaderName = HeaderName::from_static("virtax-browser");
const BROWSER_VOUCH: HeaderName = HeaderName::from_static("virtax-browser-vouch");
/// The console's own peer, which the console alone says to control.
const BROWSER_VIA: HeaderName = HeaderName::from_static("virtax-browser-via");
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
    Machine {
        standing: Standing,
        wakes: Wakes,
    },
    /// The console, at one of the cluster's own names, held to as long as
    /// the name serves it to the caller.
    Console(Controls, OwnStanding),
}

/// What a connection, or a stream upgraded on it, holds to: its host (and
/// the machine it goes to), or the cluster's own name it is for.
#[derive(Clone)]
enum Watch {
    Host(Standing, Holds),
    Own(OwnStanding),
}

pub struct Forwarding {
    learned: Learned,
    to: Upstream,
    caller: IpAddr,
    name: DnsName,
    client: Client<Connector, Incoming>,
    /// The connection's place in the node's count, which a stream it is
    /// upgraded to keeps.
    admitted: super::bounds::Admitted,
}

#[derive(Clone)]
struct Connector {
    preface: Preface,
    controls: Option<Controls>,
    /// For a machine's host: what each of its connects is raced against,
    /// retried and background ones among them: the connection's host, and
    /// the address dialed against where that host points. Not the name a
    /// request asked for under the host's wildcard: the connector is given an
    /// address alone, and connections are kept per address, not per name, so
    /// a request's own name is held to by `until_connected` on its first
    /// connect only, not on one it is sent again over.
    standing: Option<Standing>,
    learned: Learned,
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
        admitted: super::bounds::Admitted,
    ) -> Self {
        let (controls, standing) = match &to {
            Upstream::Machine { standing, .. } => (None, Some(standing.clone())),
            Upstream::Console(controls, _) => (Some(controls.clone()), None),
        };
        let client = Client::builder(TokioExecutor::new())
            .pool_timer(TokioTimer::new())
            .build(Connector {
                preface,
                controls,
                standing,
                learned: learned.clone(),
            });
        Self {
            learned,
            to,
            caller: caller.to_canonical(),
            name,
            client,
            admitted,
        }
    }

    /// Where a request for the machine goes, and what it holds to there: its
    /// machine reached, and the connection's host still its own at that
    /// moment. What refuses it is its answer.
    async fn toward_machine(
        &self,
        standing: &Standing,
        wakes: &Wakes,
        headers: &HeaderMap,
        uri: &Uri,
    ) -> Result<(String, Option<Watch>, Sent), Refusal> {
        let current = match standing.now() {
            Ok(current) => current,
            Err(lost) => {
                tracing::debug!(reason = %lost, "a request came as its connection ended");
                return Err(Refusal::Gone(Gone::Nowhere));
            }
        };
        let asking = match asked(headers, uri) {
            Asked::Differ => return Err(Refusal::Gone(Gone::TwoNames)),
            Asked::Malformed => return Err(Refusal::Malformed),
            Asked::NotAName => return Err(Refusal::Gone(Gone::AnotherName)),
            Asked::Name(None) => None,
            Asked::Name(Some(asking)) => match self.ours(&current, &asking.name) {
                true => Some(asking),
                false => return Err(Refusal::Gone(Gone::AnotherName)),
            },
        };
        // A request for another name than the connection's, one its
        // host's wildcard covers, holds to that name, its stream once
        // upgraded and its response's body alike: they end once that
        // name is no longer this host's, or no longer lets the caller
        // in, as the connection does for its own; an upgraded stream
        // ends too once the host is pointed elsewhere.
        let holding = match &asking {
            Some(asking) if asking.name != self.name => Standing::new(
                self.learned.clone(),
                asking.name.clone(),
                self.caller,
                current.host(),
            ),
            _ => standing.clone(),
        };
        let at = match wakes.reach(&self.learned, current.host()).await {
            Ok(at) => at,
            Err(unreachable) => return Err(Refusal::Gone(Gone::from(&unreachable))),
        };
        // The view asked once more between the wait and the request, whichever of
        // its waiters was woken first: a request whose host holds no longer once its
        // machine runs is passed to none (public 3354).
        let holds = Holds::Target(current.host().to.clone());
        if let Err(lost) = holding.still(&holds) {
            tracing::debug!(reason = %lost, "a request's host went while its machine woke");
            return Err(Refusal::Gone(Gone::Nowhere));
        }
        Ok((
            at.to_string(),
            Some(Watch::Host(holding, holds)),
            Sent::Machine(asking),
        ))
    }

    async fn pass(&self, mut request: Request<Incoming>) -> Response<Body> {
        let upgrading = upgrading(&request);
        let (at, held, sent) = match &self.to {
            Upstream::Machine { standing, wakes } => {
                match self
                    .toward_machine(standing, wakes, request.headers(), request.uri())
                    .await
                {
                    Ok(toward) => toward,
                    Err(Refusal::Gone(gone)) => return unanswered(gone),
                    Err(Refusal::Malformed) => return malformed_request(),
                }
            }
            // The console is asked for by its own name only, checked as a
            // machine's host is: a request for another name, or for two, or
            // one not a name, is refused before it reaches the console.
            Upstream::Console(_, own) => match asked(request.headers(), request.uri()) {
                Asked::Differ => return unanswered(Gone::TwoNames),
                Asked::Malformed => return malformed_request(),
                Asked::NotAName => return unanswered(Gone::AnotherName),
                Asked::Name(Some(asking)) if asking.name != self.name => {
                    return unanswered(Gone::AnotherName);
                }
                Asked::Name(asking) => (
                    CONSOLES.to_owned(),
                    Some(Watch::Own(own.clone())),
                    Sent::Console(asking),
                ),
            },
        };
        let downstream = match upgrading {
            Upgrading::Yes => Some(hyper::upgrade::on(&mut request)),
            Upgrading::No => None,
        };
        let (mut parts, body) = request.into_parts();
        let (host, forwarded_host) = match &sent {
            Sent::Machine(Some(asking)) => (
                HeaderValue::from_str(&asking.sent()).ok(),
                HeaderValue::from_str(asking.name.as_str()).ok(),
            ),
            Sent::Machine(None) => {
                let own = HeaderValue::from_str(self.name.as_str()).ok();
                (own.clone(), own)
            }
            Sent::Console(asking) => {
                let host = asking
                    .as_ref()
                    .and_then(|asking| HeaderValue::from_str(&asking.sent()).ok())
                    .or_else(|| HeaderValue::from_str(self.name.as_str()).ok());
                (host.clone(), host)
            }
        };
        strip(&mut parts.headers, upgrading);
        if parts.version == Version::HTTP_2 {
            join_cookies(&mut parts.headers);
        }
        if let Some(host) = host {
            parts.headers.insert(header::HOST, host);
        }
        if let Some(forwarded_host) = forwarded_host {
            parts.headers.insert(X_FORWARDED_HOST, forwarded_host);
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
        // Only this node names the browser to the console, never the caller.
        parts.headers.remove(BROWSER);
        parts.headers.remove(BROWSER_VOUCH);
        parts.headers.remove(BROWSER_VIA);
        if let Upstream::Console(controls, _) = &self.to
            && let Some(vouch) = controls.vouch()
        {
            let (browser, said) = vouched_browser(vouch, self.caller);
            parts.headers.insert(BROWSER, browser);
            parts.headers.insert(BROWSER_VOUCH, said);
        }
        parts.uri = upstream(&at, &parts.uri);
        parts.version = Version::HTTP_11;
        let mut request = Request::from_parts(parts, body);
        // A request for the connection's own name is held to by the
        // connector's race alone, which watches that name's host and the
        // address dialed; one for another name under the host's wildcard is
        // held to that name too until it has its connection.
        let another = match (&self.to, &held, &sent) {
            (
                Upstream::Machine { .. },
                Some(Watch::Host(holding, holds)),
                Sent::Machine(Some(asking)),
            ) if asking.name != self.name => Some((
                hyper_util::client::legacy::connect::capture_connection(&mut request),
                holding,
                holds,
            )),
            _ => None,
        };
        let asking = self.client.request(request);
        let answered = match another {
            Some((connected, holding, holds)) => {
                match until_connected(asking, connected, holding, holds).await {
                    Ok(answered) => answered,
                    Err(lost) => {
                        tracing::debug!(reason = %lost, %at, "a request's host went while its machine was dialed");
                        return unanswered(Gone::Nowhere);
                    }
                }
            }
            None => asking.await,
        };
        let mut response = match answered {
            Ok(response) => response,
            Err(error) => {
                tracing::debug!(error = ?anyhow::Error::from(error), %at, "a request was not answered");
                return unanswered(match (&self.to, &held) {
                    (Upstream::Machine { .. }, Some(Watch::Host(holding, holds)))
                        if holding.still(holds).is_err() =>
                    {
                        Gone::Nowhere
                    }
                    (Upstream::Machine { .. }, _) => Gone::Silent,
                    (Upstream::Console(..), _) => Gone::NoConsole,
                });
            }
        };
        let for_another = match &sent {
            Sent::Machine(Some(asking)) => asking.name != self.name,
            Sent::Machine(None) | Sent::Console(_) => false,
        };
        match (downstream, response.status(), held) {
            (Some(downstream), StatusCode::SWITCHING_PROTOCOLS, held) => {
                let upstream = hyper::upgrade::on(&mut response);
                // The stream holds the connection's place in the node's
                // count for as long as it is open.
                tokio::spawn(join(downstream, upstream, held, self.admitted.clone()));
            }
            // A response for another name is answered as one for the
            // connection's own: to its end by the machine it went to, also
            // when the host is pointed elsewhere meanwhile, and ended once
            // that name is no longer the host's, or no longer lets the
            // caller in.
            (_, _, Some(watch)) if for_another => {
                strip(response.headers_mut(), Upgrading::No);
                let watch = match watch {
                    Watch::Host(holding, _) => Watch::Host(holding, Holds::Host),
                    own @ Watch::Own(_) => own,
                };
                return response.map(|body| HeldBody::new(body, watch).boxed_unsync());
            }
            _ => strip(response.headers_mut(), Upgrading::No),
        }
        response.map(|body| body.map_err(Failed::from).boxed_unsync())
    }
}

impl Forwarding {
    /// Whether a request that names `asked` is for the connection's host:
    /// its own name, or one its wildcard covers that no other host has, in
    /// the view the connection's host was last looked up in.
    fn ours(&self, current: &Current, asked: &DnsName) -> bool {
        asked == &self.name
            || matches!(
                current.view().served_for(asked),
                Some(Served::Host(serving)) if serving.id == current.host().id
            )
    }
}

/// What a request's Host is made of: the name it asked for as it was
/// checked, with the port it was given, or the connection's own; the console
/// is forwarded the same, so a page's origin at another port is its own.
enum Sent {
    Machine(Option<Asking>),
    Console(Option<Asking>),
}

/// The name a request asks for: its Host, or its authority when it has no
/// Host; the two of HTTP/2 are one name, and a request has one Host at most.
enum Asked {
    Name(Option<Asking>),
    NotAName,
    Differ,
    /// Not a host and an optional numeric port, as Host's grammar has it:
    /// no user, no port that is not a number.
    Malformed,
}

/// A name a request asks for, and the port it gave with it.
struct Asking {
    name: DnsName,
    port: Option<u16>,
}

impl Asking {
    fn of(authority: &Authority) -> Option<Self> {
        Some(Self {
            name: authority.host().parse().ok()?,
            port: authority.port_u16(),
        })
    }

    /// The Host the machine is sent: the name as it was checked, never as
    /// the caller spelled it.
    fn sent(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.name),
            None => self.name.to_string(),
        }
    }
}

fn malformed(authority: &Authority) -> bool {
    let text = authority.as_str();
    let after_host = text.rfind(']').map_or(text, |at| &text[at + 1..]);
    text.contains('@')
        || after_host.rfind(':').is_some_and(|at| {
            let port = &after_host[at + 1..];
            !port.is_empty() && port.parse::<u16>().is_err()
        })
}

fn asked(headers: &HeaderMap, uri: &Uri) -> Asked {
    if headers.get_all(header::HOST).iter().nth(1).is_some() {
        return Asked::Differ;
    }
    let host = headers.get(header::HOST).map(|host| {
        host.to_str()
            .ok()
            .and_then(|host| host.parse::<Authority>().ok())
    });
    if host
        .as_ref()
        .is_some_and(|host| host.as_ref().is_none_or(malformed))
        || uri.authority().is_some_and(malformed)
    {
        return Asked::Malformed;
    }
    match (host, uri.authority()) {
        (Some(None), _) => Asked::Malformed,
        (Some(Some(host)), Some(authority)) => match (Asking::of(&host), Asking::of(authority)) {
            (Some(host), Some(authority)) if host.name == authority.name => Asked::Name(Some(host)),
            (Some(_) | None, Some(_) | None) => Asked::Differ,
        },
        (Some(Some(host)), None) => {
            Asking::of(&host).map_or(Asked::NotAName, |host| Asked::Name(Some(host)))
        }
        (None, Some(authority)) => {
            Asking::of(authority).map_or(Asked::NotAName, |asking| Asked::Name(Some(asking)))
        }
        (None, None) => Asked::Name(None),
    }
}

/// A request to a machine, given up if what it holds to goes before its
/// connection to the machine is made: its host gone, pointed elsewhere than
/// its check found or closed to its caller, the view read afresh each time
/// this is polled, as the connect may end in the same poll that a change is
/// learned. Once connected it is answered by its machine, whatever changes.
async fn until_connected<F, T>(
    asking: F,
    mut connected: hyper_util::client::legacy::connect::CaptureConnection,
    holding: &Standing,
    holds: &Holds,
) -> Result<T, super::standing::Lost>
where
    F: Future<Output = T>,
{
    let mut asking = std::pin::pin!(asking);
    // A kept connection is checked out in the request's first poll: once it
    // has one, nothing more is watched.
    if let Poll::Ready(answered) =
        std::future::poll_fn(|context| Poll::Ready(asking.as_mut().poll(context))).await
    {
        return Ok(answered);
    }
    if connected.connection_metadata().is_some() {
        return Ok(asking.await);
    }
    let mut going = std::pin::pin!(holding.lost(holds.clone()));
    let lost = std::future::poll_fn(|context| match holding.still(holds) {
        Err(lost) => Poll::Ready(lost),
        Ok(()) => going.as_mut().poll(context),
    });
    tokio::select! {
        biased;
        lost = lost => return Err(lost),
        answered = &mut asking => return Ok(answered),
        _ = connected.wait_for_connection_metadata() => {}
    }
    Ok(asking.await)
}

pub async fn serve<S>(outside: S, forwarding: Forwarding)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let watch = match &forwarding.to {
        Upstream::Machine { standing, .. } => Watch::Host(standing.clone(), Holds::Host),
        Upstream::Console(_, own) => Watch::Own(own.clone()),
    };
    let forwarding = Arc::new(forwarding);
    // A request is under way from its head until its response's last byte;
    // the connection is closed after a while with none.
    let under = super::bounds::UnderWay::new();
    let counting = under.clone();
    let service = hyper::service::service_fn(move |request| {
        let forwarding = Arc::clone(&forwarding);
        let answering = counting.begin();
        async move {
            let started = std::time::Instant::now();
            let upstream = match forwarding.to {
                Upstream::Machine { .. } => crate::metered::UpstreamKind::Machine,
                Upstream::Console(..) => crate::metered::UpstreamKind::Console,
            };
            let response = forwarding.pass(request).await;
            crate::metered::http_forwarded(upstream, response.status().as_u16(), started);
            Ok::<_, Infallible>(response.map(|body| Counted {
                body,
                answering: Some(answering),
            }))
        }
    });
    let mut server = auto::Builder::new(TokioExecutor::new());
    server
        .http2()
        .initial_stream_window_size(STREAM_WINDOW)
        .initial_connection_window_size(CONNECTION_WINDOW);
    // Until the caller has taken the last of an answer, the connection is
    // not idle: a write that waits for the caller to read holds it, for the
    // idle time from when it began to wait. A caller that takes nothing for
    // that long has the connection closed, its answer under way or not.
    let outside = under.writing(outside);
    let serving = server.serve_connection_with_upgrades(TokioIo::new(outside), service);
    tokio::select! {
        biased;
        lost = lost(Some(&watch)) => {
            tracing::info!(reason = %lost, "ending the connection");
        }
        () = under.idle(super::bounds::BETWEEN_REQUESTS) => {
            tracing::debug!("a connection with no request for a while is closed");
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

/// Joins the Cookie fields of a request that came over HTTP/2, where a
/// caller may send each cookie in a field of its own, into one, in the order
/// they came, as HTTP/1.1 has them (RFC 9113, 8.2.3).
fn join_cookies(headers: &mut HeaderMap) {
    let mut fields = headers.get_all(header::COOKIE).iter();
    let Some(first) = fields.next() else {
        return;
    };
    let mut joined = first.as_bytes().to_vec();
    let mut more = false;
    for field in fields {
        joined.extend_from_slice(b"; ");
        joined.extend_from_slice(field.as_bytes());
        more = true;
    }
    if !more {
        return;
    }
    if let Ok(joined) = HeaderValue::from_bytes(&joined) {
        headers.insert(header::COOKIE, joined);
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

/// A response's body for a request for another name than its connection's:
/// it ends, broken, once that name holds no longer, though the connection's
/// own name still does.
/// A response's body, its request counted as under way until the body ends
/// or is given up.
struct Counted {
    body: Body,
    answering: Option<super::bounds::Answering>,
}

impl hyper::body::Body for Counted {
    type Data = Bytes;
    type Error = Failed;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, Failed>>> {
        let this = self.get_mut();
        let polled = Pin::new(&mut this.body).poll_frame(cx);
        if matches!(polled, Poll::Ready(None | Some(Err(_)))) {
            this.answering = None;
        }
        polled
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}

struct HeldBody {
    body: Incoming,
    lost: Option<Pin<Box<dyn Future<Output = super::standing::Lost> + Send>>>,
}

impl HeldBody {
    fn new(body: Incoming, watch: Watch) -> Self {
        Self {
            body,
            lost: Some(Box::pin(async move { lost(Some(&watch)).await })),
        }
    }
}

impl hyper::body::Body for HeldBody {
    type Data = Bytes;
    type Error = Failed;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, Failed>>> {
        let this = self.get_mut();
        if let Some(lost) = &mut this.lost
            && let Poll::Ready(lost) = lost.as_mut().poll(cx)
        {
            this.lost = None;
            tracing::info!(reason = %lost, "ending a response");
            return Poll::Ready(Some(Err(Box::new(lost))));
        }
        Pin::new(&mut this.body)
            .poll_frame(cx)
            .map_err(Failed::from)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}

async fn lost(watch: Option<&Watch>) -> super::standing::Lost {
    match watch {
        Some(Watch::Host(standing, holds)) => standing.lost(holds.clone()).await,
        Some(Watch::Own(own)) => own.lost().await,
        None => std::future::pending().await,
    }
}

async fn join(
    downstream: hyper::upgrade::OnUpgrade,
    upstream: hyper::upgrade::OnUpgrade,
    held: Option<Watch>,
    admitted: super::bounds::Admitted,
) {
    let (outside, machine) = match tokio::try_join!(downstream, upstream) {
        Ok(both) => both,
        Err(error) => {
            tracing::debug!(%error, "an upgrade did not happen");
            return;
        }
    };
    carried(TokioIo::new(outside), TokioIo::new(machine), held, admitted).await;
}

/// An upgraded connection's bytes carried both ways until an end closes it,
/// its host lets the caller go, or its caller takes nothing of what is sent
/// it for a while ([`super::bounds::UnderWay::stalled`]); a quiet one is
/// kept. Its place in the node's count is given back then.
async fn carried<O, M>(
    outside: O,
    mut machine: M,
    held: Option<Watch>,
    admitted: super::bounds::Admitted,
) where
    O: AsyncRead + AsyncWrite + Unpin,
    M: AsyncRead + AsyncWrite + Unpin,
{
    let under = super::bounds::UnderWay::new();
    let mut outside = under.writing(outside);
    let copied = tokio::io::copy_bidirectional_with_sizes(
        &mut outside,
        &mut machine,
        super::BUFFER,
        super::BUFFER,
    );
    tokio::select! {
        biased;
        lost = lost(held.as_ref()) => {
            tracing::info!(reason = %lost, "ending an upgraded connection");
        }
        () = under.stalled(super::bounds::BETWEEN_REQUESTS) => {
            tracing::debug!("an upgraded connection whose caller takes nothing is closed");
        }
        copied = copied => if let Err(error) = copied {
            tracing::debug!(%error, "an upgraded connection broke");
        },
    }
    drop(admitted);
}

/// Why a request for the machine is refused before it is passed on.
#[derive(Debug, Clone, Copy)]
enum Refusal {
    Gone(Gone),
    Malformed,
}

#[derive(Debug, Clone, Copy)]
enum Gone {
    Stopped,
    Nowhere,
    Silent,
    NoConsole,
    AnotherName,
    TwoNames,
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

/// A request whose Host or authority is not one: 400, with nothing more
/// said, as for any request the node cannot read.
fn malformed_request() -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::new())
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    *response.status_mut() = StatusCode::BAD_REQUEST;
    response
}

fn unanswered(gone: Gone) -> Response<Body> {
    let words = match gone {
        Gone::Stopped => "the machine is not running\n",
        Gone::Nowhere => "the machine cannot be reached\n",
        Gone::Silent => "the machine does not answer\n",
        Gone::NoConsole => "the console cannot be reached\n",
        Gone::AnotherName => "this connection is for another name\n",
        Gone::TwoNames => "the request names two hosts\n",
    };
    let mut response = Response::new(
        Full::new(Bytes::from_static(words.as_bytes()))
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    *response.status_mut() = match gone {
        Gone::Stopped | Gone::Nowhere | Gone::Silent => StatusCode::BAD_GATEWAY,
        Gone::NoConsole => StatusCode::SERVICE_UNAVAILABLE,
        Gone::AnotherName => StatusCode::MISDIRECTED_REQUEST,
        Gone::TwoNames => StatusCode::BAD_REQUEST,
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
        let standing = self.standing.clone();
        let learned = self.learned.clone();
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
            let Some(standing) = standing else {
                return machine::dial(at, preface).await.map(TokioIo::new);
            };
            aimed(&standing, &at)?;
            // Every connect to a machine, a request's first, one it is sent
            // again over and one made in the background alike, holds to where
            // its host pointed when it began: it is given up, and closed empty
            // if already made, once the host goes or points elsewhere.
            let mut learned = learned;
            learned.borrow_and_update();
            let mut dialing = std::pin::pin!(machine::dial_checked(at.as_str(), preface, || {
                aimed(&standing, &at)
            }));
            loop {
                tokio::select! {
                    biased;
                    changed = learned.changed() => {
                        aimed(&standing, &at)?;
                        if changed.is_err() {
                            return dialing.await.map(TokioIo::new);
                        }
                    }
                    dialed = &mut dialing => return dialed.map(TokioIo::new),
                }
            }
        })
    }
}

/// Whether `at` is still where the connection's host sends its machine's
/// connections, as the view has it now.
fn aimed(standing: &Standing, at: &str) -> Result<(), Unanswered> {
    let elsewhere = |why: String| Unanswered::Refused(io::Error::other(why));
    let current = standing.now().map_err(|lost| elsewhere(lost.to_string()))?;
    match machine::reach(current.view(), current.host().to.as_ref()) {
        Ok(to) if to.to_string() == at => Ok(()),
        Ok(to) => Err(elsewhere(format!(
            "the host's machine is now at {to}, not {at}"
        ))),
        Err(unreachable) => Err(elsewhere(unreachable.to_string())),
    }
}

/// The headers that name `browser` to the console, with what `vouch` says
/// of it, in base64.
fn vouched_browser(
    vouch: &virtax_cluster::proof::Vouch,
    browser: IpAddr,
) -> (HeaderValue, HeaderValue) {
    use base64::Engine as _;
    let said = vouch.of(
        &virtax_cluster::proof::Vouched::Browser(browser),
        std::time::SystemTime::now(),
    );
    let said = base64::engine::general_purpose::STANDARD_NO_PAD.encode(said);
    (
        HeaderValue::from_str(&browser.to_string()).expect("an address is a header's value"),
        HeaderValue::from_str(&said).expect("base64 is a header's value"),
    )
}

#[cfg(test)]
mod carried_tests;
#[cfg(test)]
mod while_waking_tests;
