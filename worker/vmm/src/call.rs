use std::pin::Pin;

use bytes::{Buf, BufMut, Bytes};
use hyper_util::rt::TokioIo;
use tokio_stream::{Stream, StreamExt};
use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder};
use tonic::codegen::http::uri::PathAndQuery;
use tonic::transport::{Channel, Endpoint, Uri};
use tonic::{Response, Status};
use virtax_program::passed::{FailingCodec, Passed, failing, pass_on};

use crate::proto::{CallRequest, Characters};
use crate::vm::virtio::vsock::Connector;

// One message each way, as the worker's client to the vmm and the vmm's
// orders server take (tonic's default): no honest call carries more.
const MOST_MESSAGE: usize = virtax_program::LARGEST_CALL_MESSAGE;

pub const PORT: u32 = 7410;
const FRAME: u32 = 256 * 1024;
/// The vmm's windows of a connection to init: what one stream may leave
/// unread at the vmm, and the whole connection as every stream's share at
/// once (init takes at most virtax_init_proto::windows::STREAMS, held by a
/// test), so that what a caller leaves unread of one call's answers never
/// holds another call's (public 3186). Smaller than init's own: what the vmm
/// holds is the host's memory, in no cgroup of the machine's, so a guest that
/// writes fast into every call while their readers are slow puts at most
/// 256 MiB in one vmm. As fast out of a call as before it (bulk out of one
/// exec), where 128 KiB was slower.
const STREAM_WINDOW: u32 = 256 << 10;
const CONNECTION_WINDOW: u32 = STREAM_WINDOW * (CALLS as u32 + 1);
/// The most calls open on one connection to init at once: one more waits
/// until one of them ends ([`call_held`]). Init takes one stream more than
/// this, for the watch's ask whether it is there, which so always has a
/// stream however many calls are open (init's virtax_init_proto::windows,
/// held equal by a test).
const CALLS: usize = 1024;

pub type Answers = Pin<Box<dyn Stream<Item = Result<Characters, Status>> + Send>>;

#[derive(Debug, Clone, Copy, Default)]
pub struct Raw;

impl Codec for Raw {
    type Encode = Bytes;
    type Decode = Bytes;
    type Encoder = Raw;
    type Decoder = Raw;

    fn encoder(&mut self) -> Raw {
        Raw
    }

    fn decoder(&mut self) -> Raw {
        Raw
    }
}

impl Encoder for Raw {
    type Item = Bytes;
    type Error = Status;

    fn encode(&mut self, item: Bytes, into: &mut EncodeBuf<'_>) -> Result<(), Status> {
        into.put(item);
        Ok(())
    }
}

impl Decoder for Raw {
    type Item = Bytes;
    type Error = Status;

    fn decode(&mut self, from: &mut DecodeBuf<'_>) -> Result<Option<Bytes>, Status> {
        Ok(Some(from.copy_to_bytes(from.remaining())))
    }
}

/// How often init is asked whether it is there while its machine runs, and
/// how long its answer is waited for each time. Only the machine's running
/// time counts: while it is held paused, init is not asked, and its silence
/// is no sign (control/inside: what is open into a paused machine waits for
/// as long as the pause lasts).
const PING: std::time::Duration = std::time::Duration::from_secs(5);

/// How much of its machine's running time init may go without a word on its
/// connection, an answer to an ask or anything else, before the connection
/// is taken for dropped and cut, so that the next call opens a new one. A
/// machine that runs but is slow, its processors given no time on a busy
/// worker or waiting on its memory, is silent for seconds, and what is open
/// into it lives through that (public 3183).
const SILENT: std::time::Duration = std::time::Duration::from_secs(60);

/// What init is asked to tell that it is there: no init has the method, and
/// its answer that it has none is the sign, from any build of init.
const ALIVE: &str = "/virtax.init.Init/Alive";

/// The ask of how the machine's command ends ([`ENDED`]).
pub const ENDED: &str = "/virtax.init.Init/Ended";

/// The machine's own beginning, stop and hooks, and the check and replace of
/// its init library: short calls with no input, on which the machine's start,
/// its clean end and its upgrade hang.
const OWN: [&str; 5] = [
    "/virtax.init.Init/Begin",
    "/virtax.init.Init/Stop",
    "/virtax.init.Init/Told",
    "/virtax.init.Root/Which",
    "/virtax.init.Root/Replace",
];

/// Which connection to init a call is made on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The ask of how the machine's command ends, on a connection of its
    /// own: it waits up to half a minute and is answered then, whatever
    /// became of the machine meanwhile. After a carry-on (a point's copy, a
    /// wake, a move) the connection a call had is reset at init's first
    /// byte on it, and every call on it with it; so that ask's answer is
    /// written on no connection another call holds, and the calls on the
    /// other see only what they themselves write.
    Ended,
    /// The machine's beginning, stop, hooks and library check ([`OWN`]), on
    /// a connection no other call shares, so that what another call leaves
    /// on its connection, or how many calls are open on it, never keeps them
    /// from init: a stop always reaches it, and an upgrade's check never
    /// waits behind open calls (public 3186).
    Own,
    /// Every other call, on one connection they share.
    Calls,
}

/// The connection `method` is called on.
pub fn kind(method: &str) -> Kind {
    match method {
        ENDED => Kind::Ended,
        method if OWN.contains(&method) => Kind::Own,
        _ => Kind::Calls,
    }
}

/// The connections to init a run's calls are made on, one of each [`Kind`];
/// each opened when first needed, and again after it broke.
#[derive(Default)]
pub struct Connections {
    calls: Option<(u64, Watched)>,
    own: Option<(u64, Watched)>,
    ended: Option<(u64, Watched)>,
}

impl Connections {
    fn kept(&mut self, kind: Kind) -> &mut Option<(u64, Watched)> {
        match kind {
            Kind::Ended => &mut self.ended,
            Kind::Own => &mut self.own,
            Kind::Calls => &mut self.calls,
        }
    }

    /// The connection a call of run `run` is made on, opened by `open` when
    /// there is none for this run.
    pub fn of(&mut self, kind: Kind, run: u64, open: impl FnOnce() -> Watched) -> Channel {
        self.held(kind, run, open).0
    }

    /// [`Connections::of`], with the calls the connection may still carry,
    /// for [`call_held`].
    pub fn held(
        &mut self,
        kind: Kind,
        run: u64,
        open: impl FnOnce() -> Watched,
    ) -> (Channel, std::sync::Arc<tokio::sync::Semaphore>) {
        let kept = self.kept(kind);
        match kept {
            Some((of, watched)) if *of == run => (watched.channel.clone(), watched.permits()),
            _ => {
                let watched = open();
                let held = (watched.channel.clone(), watched.permits());
                *kept = Some((run, watched));
                held
            }
        }
    }

    /// A call of run `run` found its connection broken: the next is made on
    /// a new one. Whether it was this run's to let go.
    pub fn broke(&mut self, kind: Kind, run: u64) -> bool {
        let kept = self.kept(kind);
        let ours = kept.as_ref().is_some_and(|(of, _)| *of == run);
        if ours {
            *kept = None;
        }
        ours
    }
}

/// A connection to init, with what watches it: the watch ends once this is
/// let go.
pub struct Watched {
    channel: Channel,
    /// The calls the connection may still carry ([`CALLS`]).
    permits: std::sync::Arc<tokio::sync::Semaphore>,
    _watch: tokio_util::sync::DropGuard,
}

/// A connection let go closes its permits: a call waiting for one fails at
/// once, never left to go on over a connection with no watch.
impl Drop for Watched {
    fn drop(&mut self) {
        self.permits.close();
    }
}

impl Watched {
    pub fn channel(&self) -> Channel {
        self.channel.clone()
    }

    /// The calls the connection may still carry, for [`call_held`].
    pub fn permits(&self) -> std::sync::Arc<tokio::sync::Semaphore> {
        std::sync::Arc::clone(&self.permits)
    }

    /// A connection kept with no watch, as a test's own to an init it runs.
    pub fn unwatched(channel: Channel) -> Self {
        Self {
            channel,
            permits: std::sync::Arc::new(tokio::sync::Semaphore::new(CALLS)),
            _watch: tokio_util::sync::CancellationToken::new().drop_guard(),
        }
    }
}

/// A machine that is never held paused, for a connection made without one.
pub fn running() -> tokio::sync::watch::Receiver<bool> {
    tokio::sync::watch::channel(false).1
}

/// The connection to init in the machine `connector` reaches, `paused`
/// saying when its processors are held paused. Every [`PING`] of the
/// machine's running time init is asked whether it is there; one from which
/// nothing at all has come for [`SILENT`] of running time has its connection
/// cut, which ends every call on it, and the next call opens a new one. While the
/// machine is paused nothing is asked or counted, and what is open on the
/// connection waits.
pub fn channel(connector: Connector, paused: tokio::sync::watch::Receiver<bool>) -> Watched {
    watched(
        move || {
            let connector = connector.clone();
            Box::pin(async move { connector.connect_when_listening(PORT).await })
        },
        paused,
    )
}

/// What opens a connection to init: the vsock in the machine, or a test's
/// own.
type Opened<T> = Pin<Box<dyn std::future::Future<Output = std::io::Result<T>> + Send>>;

/// [`channel`] over connections `connect` opens.
fn watched<T>(
    connect: impl Fn() -> Opened<T> + Clone + Send + 'static,
    paused: tokio::sync::watch::Receiver<bool>,
) -> Watched
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let endpoint = Endpoint::from_static("http://machine")
        .max_frame_size(FRAME)
        // What a caller leaves unread of a call's answers holds only that
        // call's share of the connection, never another call's.
        .initial_stream_window_size(STREAM_WINDOW)
        .initial_connection_window_size(CONNECTION_WINDOW);
    watched_with(connect, paused, endpoint)
}

/// [`watched`] over `endpoint`: a test's, to see what the windows do.
fn watched_with<T>(
    connect: impl Fn() -> Opened<T> + Clone + Send + 'static,
    paused: tokio::sync::watch::Receiver<bool>,
    endpoint: Endpoint,
) -> Watched
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let current = std::sync::Arc::new(std::sync::Mutex::new(Current::default()));
    let opening = std::sync::Arc::clone(&current);
    let channel = endpoint.connect_with_connector_lazy(tower::service_fn(move |_: Uri| {
        let connect = connect.clone();
        let opening = std::sync::Arc::clone(&opening);
        async move {
            let stream = connect().await?;
            let cut = tokio_util::sync::CancellationToken::new();
            let heard = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
            *lock(&opening) = Current {
                cut: Some(cut.clone()),
                heard: std::sync::Arc::clone(&heard),
            };
            Ok::<_, std::io::Error>(TokioIo::new(Cuttable::new(stream, cut, heard)))
        }
    }));
    let retired = tokio_util::sync::CancellationToken::new();
    tokio::spawn(watch(channel.clone(), paused, current, retired.clone()));
    Watched {
        channel,
        permits: std::sync::Arc::new(tokio::sync::Semaphore::new(CALLS)),
        _watch: retired.drop_guard(),
    }
}

/// The connection the channel has now, to be cut when init is silent, and
/// how many reads have brought something from init on it.
#[derive(Default)]
struct Current {
    cut: Option<tokio_util::sync::CancellationToken>,
    heard: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Asks init whether it is there every [`PING`] of the machine's running
/// time, and cuts the connection it has once nothing has come from init on
/// it for [`SILENT`] of running time; until `retired`.
async fn watch(
    channel: Channel,
    mut paused: tokio::sync::watch::Receiver<bool>,
    current: std::sync::Arc<std::sync::Mutex<Current>>,
    retired: tokio_util::sync::CancellationToken,
) {
    // Whether the machine's pauses can still change: they cannot once its
    // vmm let go of the machine, and the connection is retired then anyway.
    let mut followed = true;
    // The connection last watched, what had been heard on it then, and for
    // how much running time since nothing has come.
    let mut watching: Option<std::sync::Arc<std::sync::atomic::AtomicU64>> = None;
    let mut heard_then = 0;
    let mut silent = std::time::Duration::ZERO;
    loop {
        // PING of running time: begun again at every pause.
        let ran = loop {
            while followed && *paused.borrow_and_update() {
                tokio::select! {
                    () = retired.cancelled() => return,
                    changed = paused.changed() => followed = changed.is_ok(),
                }
            }
            tokio::select! {
                () = retired.cancelled() => return,
                () = tokio::time::sleep(PING) => break true,
                changed = paused.changed(), if followed => followed = changed.is_ok(),
            }
        };
        let (now, heard) = {
            let current = lock(&current);
            (current.cut.clone(), std::sync::Arc::clone(&current.heard))
        };
        let cut = match (ran, now) {
            (true, Some(cut)) if !cut.is_cancelled() => cut,
            _ => continue,
        };
        let read =
            |heard: &std::sync::atomic::AtomicU64| heard.load(std::sync::atomic::Ordering::Acquire);
        if !watching
            .as_ref()
            .is_some_and(|watched| std::sync::Arc::ptr_eq(watched, &heard))
        {
            watching = Some(std::sync::Arc::clone(&heard));
            heard_then = read(&heard);
            silent = std::time::Duration::ZERO;
        }
        tokio::select! {
            () = retired.cancelled() => return,
            answered = tokio::time::timeout(PING, alive(channel.clone())) => {
                let now = read(&heard);
                match answered.is_ok() || now != heard_then {
                    true => silent = std::time::Duration::ZERO,
                    false if !*paused.borrow() => silent += PING + PING,
                    false => {}
                }
                heard_then = now;
                if silent >= SILENT {
                    tracing::info!("nothing has come from init for {silent:?} while its machine runs: its connection is cut, and the next call opens a new one");
                    cut.cancel();
                }
            }
            // A pause begun while init was asked: its answer is no sign.
            changed = paused.changed(), if followed => followed = changed.is_ok(),
        }
    }
}

/// Asks init a method none has: any answer is a sign that it is there. The
/// ask is a stream of its own on the connection, so it relies on init taking
/// one stream more than the vmm ever opens for calls ([`CALLS`], held by
/// [`call_held`]): however many calls are open, the ask has a stream, and a
/// connection is never cut for a silence that is only its being busy.
async fn alive(channel: Channel) {
    let mut grpc = tonic::client::Grpc::new(channel);
    if grpc.ready().await.is_err() {
        return;
    }
    let _ = grpc
        .unary(
            tonic::Request::new(Bytes::new()),
            PathAndQuery::from_static(ALIVE),
            Raw,
        )
        .await;
}

/// A connection that ends at once, its reads and writes failing, when its
/// cut is cancelled.
struct Cuttable<T> {
    inner: T,
    cut: tokio_util::sync::CancellationToken,
    waiting: Pin<Box<tokio_util::sync::WaitForCancellationFutureOwned>>,
    /// Counted at every read that brings something from init: a sign that
    /// it is there, whatever it answers.
    heard: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl<T> Cuttable<T> {
    fn new(
        inner: T,
        cut: tokio_util::sync::CancellationToken,
        heard: std::sync::Arc<std::sync::atomic::AtomicU64>,
    ) -> Self {
        let waiting = Box::pin(cut.clone().cancelled_owned());
        Self {
            inner,
            cut,
            waiting,
            heard,
        }
    }

    fn cut(&mut self, cx: &mut std::task::Context<'_>) -> bool {
        self.cut.is_cancelled() || std::future::Future::poll(self.waiting.as_mut(), cx).is_ready()
    }
}

fn severed() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::ConnectionAborted,
        "init did not answer while its machine ran",
    )
}

impl<T: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for Cuttable<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if self.cut(cx) {
            return std::task::Poll::Ready(Err(severed()));
        }
        let before = buf.filled().len();
        let read = Pin::new(&mut self.inner).poll_read(cx, buf);
        if buf.filled().len() > before {
            self.heard.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        read
    }
}

impl<T: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for Cuttable<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if self.cut(cx) {
            return std::task::Poll::Ready(Err(severed()));
        }
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if self.cut(cx) {
            return std::task::Poll::Ready(Err(severed()));
        }
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

fn method(named: &str) -> Result<PathAndQuery, Status> {
    let wrong = || {
        Status::invalid_argument(format!(
            "{named:?} is not a method: a method is /<package>.<Service>/<Operation>"
        ))
    };
    let (service, operation) = named
        .strip_prefix('/')
        .and_then(|rest| rest.split_once('/'))
        .ok_or_else(wrong)?;
    if service.is_empty() || operation.is_empty() || operation.contains(['/', '?']) {
        return Err(wrong());
    }
    PathAndQuery::try_from(named).map_err(|_| wrong())
}

pub async fn call(
    channel: Channel,
    said: impl Stream<Item = Result<CallRequest, Status>> + Send + 'static,
) -> Result<Response<Answers>, Status> {
    call_with_parent(channel, said, None).await
}

/// Why a call waiting for a connection's permit failed: the connection was
/// let go before the call was made.
#[derive(Debug)]
struct LetGo;

impl std::fmt::Display for LetGo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the connection to init this call waited for was let go before it was made")
    }
}

impl std::error::Error for LetGo {}

/// Whether `status` is [`call_held`]'s failure of a call that waited for a
/// connection let go: no break of the connection the next call opens.
pub fn let_go(status: &Status) -> bool {
    std::error::Error::source(status).is_some_and(|source| source.is::<LetGo>())
}

/// Whether a call failed because its connection to init did, not because
/// init answered it so: only then is the connection let go, for the next
/// call to open a new one. A failure of the connection itself carries its
/// cause, the transport's own error, as its source. A status init answered
/// (the machine not begun, a write cut short, the machine stopping) carries
/// none, whatever its code, and holds no other call; nor is a call that
/// waited for a connection let go ([`let_go`]) a failure of the next one.
pub fn failed_connection(status: &Status) -> bool {
    !let_go(status)
        && std::error::Error::source(status).is_some()
        && matches!(
            status.code(),
            tonic::Code::Unavailable | tonic::Code::Cancelled | tonic::Code::Unknown
        )
}

/// [`call_with_parent`] on a connection that carries at most [`CALLS`] at
/// once: the call waits, holding nothing but its own task, until one of
/// `permits` is free, and holds it until its answers end or are let go.
pub async fn call_held(
    channel: Channel,
    permits: std::sync::Arc<tokio::sync::Semaphore>,
    said: impl Stream<Item = Result<CallRequest, Status>> + Send + 'static,
    parent: Option<opentelemetry::Context>,
) -> Result<Response<Answers>, Status> {
    // The permits are closed once the connection is let go (a break, a new
    // run): a call that waited for one fails then rather than going on over a
    // connection nothing watches, answered as the calls open on it are when
    // it breaks. It was never made, so it is no break of the connection the
    // next call opens ([`let_go`]); the vmm's own words go to its log.
    let permit = permits.acquire_owned().await.map_err(|_| {
        tracing::info!(
            "a call waited for the connection to init, which was let go before it was made"
        );
        let mut status = Status::unavailable("init in the machine does not answer");
        status.set_source(std::sync::Arc::new(LetGo));
        status
    })?;
    let (metadata, answers, extensions) =
        call_with_parent(channel, said, parent).await?.into_parts();
    let answers: Answers = Box::pin(answers.map(move |answer| {
        let _held = &permit;
        answer
    }));
    Ok(Response::from_parts(metadata, answers, extensions))
}

pub async fn call_with_parent(
    channel: Channel,
    said: impl Stream<Item = Result<CallRequest, Status>> + Send + 'static,
    parent: Option<opentelemetry::Context>,
) -> Result<Response<Answers>, Status> {
    use tracing::Instrument;
    use tracing_opentelemetry::OpenTelemetrySpanExt;
    use virtax_program::telemetry::grpc::{
        GuestCallKind, Side, TracedStream, classify_guest_method, finish_grpc_span, split_grpc_path,
    };

    let mut said = Box::pin(said);
    let first =
        said.next().await.transpose()?.ok_or_else(|| {
            Status::invalid_argument("a call names its method in its first message")
        })?;
    let path = method(&first.method)?;
    let span = match classify_guest_method(&first.method) {
        GuestCallKind::Traced => {
            let (service, op) = split_grpc_path(&first.method);
            let name = format!("{service}/{op}");
            let span = tracing::info_span!(
                parent: None,
                "grpc.server",
                otel.name = %name,
                otel.kind = "server",
                rpc.system = "grpc",
                rpc.service = %service,
                rpc.method = %op,
            );
            if let Some(parent) = parent {
                let _ = span.set_parent(parent);
            }
            Some(span)
        }
        GuestCallKind::Streaming => None,
    };
    // What the caller says goes on to init until it ends where the caller
    // ended it; a stream that fails fails the call to init, not ends it.
    let (send, receive) = tokio::sync::mpsc::channel(16);
    if let Some(characters) = first.said {
        let _ = send
            .send(Passed::Message(Bytes::from(characters.bytes)))
            .await;
    }
    let mut failed = pass_on(
        said,
        |request: CallRequest| request.said.map(|characters| Bytes::from(characters.bytes)),
        send,
    );
    let run = async move {
        let messages = tokio_stream::wrappers::ReceiverStream::new(receive);
        let mut client = tonic::client::Grpc::new(channel)
            .max_decoding_message_size(MOST_MESSAGE)
            .max_encoding_message_size(MOST_MESSAGE);
        client.ready().await.map_err(|error| {
            let mut status = Status::unavailable(format!("the machine cannot be reached: {error}"));
            status.set_source(std::sync::Arc::new(error));
            status
        })?;
        let (metadata, answers, _) = client
            .streaming(tonic::Request::new(messages), path, FailingCodec(Raw))
            .await?
            .into_parts();
        Ok::<_, Status>((metadata, answers))
    };
    let called = match &span {
        Some(span) => run.instrument(span.clone()).await,
        None => run.await,
    };
    let (metadata, answers) = match called {
        Ok(called) => called,
        Err(_) if let Some(said) = failed.now() => {
            let answers: Answers = Box::pin(tokio_stream::iter([Err(said)]));
            return Ok(Response::new(answers));
        }
        Err(status) => {
            if let Some(span) = &span {
                finish_grpc_span(span, status.code() as i32, Some(status.message()), true);
            }
            return Err(status);
        }
    };
    let answers = answers.map(|answer| {
        answer.map(|bytes| Characters {
            bytes: bytes.to_vec(),
        })
    });
    let answers: Answers = match span {
        Some(span) => Box::pin(failing(
            TracedStream::new(answers, span, Side::Server),
            failed,
        )),
        None => Box::pin(failing(answers, failed)),
    };
    Ok(Response::from_parts(
        metadata,
        answers,
        tonic::Extensions::default(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ask of how the machine's command ends, and the machine's own
    /// beginning, stop and hooks, are each made on a connection of their
    /// own, every other call on one they share; each is kept for its run,
    /// and one that broke is opened again for its next call while the
    /// others keep theirs (public 3186: a stop never waits behind an exec).
    #[tokio::test]
    async fn the_ended_ask_and_the_machine_s_own_calls_have_connections_of_their_own() {
        assert_eq!(kind(ENDED), Kind::Ended);
        for own in [
            "/virtax.init.Init/Begin",
            "/virtax.init.Init/Stop",
            "/virtax.init.Init/Told",
            "/virtax.init.Root/Which",
            "/virtax.init.Root/Replace",
        ] {
            assert_eq!(kind(own), Kind::Own, "{own}");
        }
        for other in [
            "/virtax.init.Init/Exec",
            "/virtax.init.Init/Tunnel",
            "/virtax.files.Files/Write",
        ] {
            assert_eq!(kind(other), Kind::Calls, "{other}");
        }
        let opened = std::cell::Cell::new(0);
        let open = || {
            opened.set(opened.get() + 1);
            Watched::unwatched(Endpoint::from_static("http://machine").connect_lazy())
        };
        let mut connections = Connections::default();
        connections.of(kind("/virtax.init.Init/Exec"), 1, open);
        connections.of(kind(ENDED), 1, open);
        connections.of(kind("/virtax.init.Init/Stop"), 1, open);
        assert_eq!(
            opened.get(),
            3,
            "three connections: the ended ask's, the machine's own, the others'"
        );
        connections.of(kind("/virtax.files.Files/Write"), 1, open);
        connections.of(kind(ENDED), 1, open);
        connections.of(kind("/virtax.init.Init/Begin"), 1, open);
        assert_eq!(opened.get(), 3, "each kept for its run");
        assert!(
            !connections.broke(Kind::Ended, 0),
            "another run's breaking lets nothing go"
        );
        assert!(
            connections.broke(Kind::Ended, 1),
            "the ended ask's connection broke"
        );
        connections.of(kind(ENDED), 1, open);
        assert_eq!(opened.get(), 4, "opened again for the next ask");
        connections.of(kind("/virtax.init.Init/Exec"), 1, open);
        connections.of(kind("/virtax.init.Init/Told"), 1, open);
        assert_eq!(opened.get(), 4, "the other calls keep theirs");
        connections.of(Kind::Calls, 2, open);
        connections.of(Kind::Own, 2, open);
        connections.of(Kind::Ended, 2, open);
        assert_eq!(opened.get(), 7, "a new run opens each again");
    }

    /// At each end the connection's window holds every stream's share at
    /// once, for as many streams as init takes: so no stream left unread
    /// holds another's, at the vmm or in init.
    #[test]
    fn each_end_s_connection_window_holds_every_stream_s_share() {
        use virtax_init_proto::windows;
        assert_eq!(
            CALLS + 1,
            windows::STREAMS as usize,
            "init takes the vmm's calls and its ask"
        );
        assert!(
            u64::from(CONNECTION_WINDOW) >= u64::from(windows::STREAMS) * u64::from(STREAM_WINDOW)
        );
        assert!(
            u64::from(windows::CONNECTION)
                >= u64::from(windows::STREAMS) * u64::from(windows::STREAM)
        );
    }

    #[test]
    fn a_method_is_a_grpc_path() {
        assert!(method("/virtax.init.Root/Which").is_ok());
        for wrong in [
            "",
            "/",
            "virtax.init.Root/Which",
            "/virtax.init.Root",
            "//Which",
            "/a/b/c",
            "/a/b?c",
        ] {
            assert!(method(wrong).is_err(), "{wrong}");
        }
    }

    pub(super) struct Long(pub(super) usize);

    #[tonic::async_trait]
    impl virtax_init_proto::init::root_server::Root for Long {
        async fn which(
            &self,
            _request: tonic::Request<virtax_init_proto::init::WhichRequest>,
        ) -> Result<tonic::Response<virtax_init_proto::init::WhichAnswer>, Status> {
            Ok(tonic::Response::new(virtax_init_proto::init::WhichAnswer {
                library: "l".repeat(self.0),
            }))
        }

        async fn replace(
            &self,
            request: tonic::Request<virtax_init_proto::init::ReplaceRequest>,
        ) -> Result<tonic::Response<virtax_init_proto::init::ReplaceAnswer>, Status> {
            Ok(tonic::Response::new(
                virtax_init_proto::init::ReplaceAnswer {
                    library: request.into_inner().library,
                },
            ))
        }
    }

    async fn answering(long: usize) -> Channel {
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(virtax_init_proto::init::root_server::RootServer::new(Long(
                    long,
                )))
                .serve_with_incoming(tokio_stream::once(Ok::<_, std::io::Error>(theirs))),
        );
        let ours = std::sync::Arc::new(std::sync::Mutex::new(Some(ours)));
        Endpoint::from_static("http://machine")
            .connect_with_connector(tower::service_fn(move |_: Uri| {
                let taken = ours.lock().ok().and_then(|mut held| held.take());
                async move {
                    taken
                        .map(TokioIo::new)
                        .ok_or_else(|| std::io::Error::other("one connection only"))
                }
            }))
            .await
            .expect("an in-memory connection")
    }

    pub(super) async fn asked(
        channel: Channel,
        method: &str,
        said: Vec<u8>,
    ) -> Result<Vec<u8>, Status> {
        let request = CallRequest {
            method: method.into(),
            said: Some(Characters { bytes: said }),
        };
        let answers = call(channel, tokio_stream::once(Ok(request))).await?;
        let mut answers = answers.into_inner();
        let mut bytes = Vec::new();
        while let Some(answer) = answers.next().await {
            bytes.extend(answer?.bytes);
        }
        Ok(bytes)
    }

    #[tokio::test]
    async fn a_message_init_sends_is_taken_up_to_the_bound_and_one_past_it_fails_the_call() {
        use prost::Message;
        let which = virtax_init_proto::init::WhichRequest {}.encode_to_vec();
        let within = asked(
            answering(1 << 20).await,
            "/virtax.init.Root/Which",
            which.clone(),
        )
        .await
        .expect("an answer within the bound comes back");
        assert!(within.len() > 1 << 20);
        let past = asked(
            answering(MOST_MESSAGE).await,
            "/virtax.init.Root/Which",
            which,
        )
        .await
        .expect_err("an answer past the bound fails the call");
        assert_ne!(past.code(), tonic::Code::Ok, "{past:?}");
    }

    #[tokio::test]
    async fn a_message_to_init_past_the_bound_is_not_sent() {
        use prost::Message;
        let replace = virtax_init_proto::init::ReplaceRequest {
            library: "l".repeat(MOST_MESSAGE),
        }
        .encode_to_vec();
        let past = asked(answering(0).await, "/virtax.init.Root/Replace", replace)
            .await
            .expect_err("a message past the bound fails the call");
        assert_ne!(past.code(), tonic::Code::Ok, "{past:?}");
    }

    /// A fake init whose Write notes how its stream ended: whole, where its
    /// sender ended it, or failed. It is a plain tonic server, as an init
    /// from before the rule is (no CutIsFailure of its own).
    #[derive(Clone, Default)]
    struct Writes(std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>);

    #[tonic::async_trait]
    impl virtax_init_proto::files::files_server::Files for Writes {
        async fn write(
            &self,
            request: tonic::Request<tonic::Streaming<virtax_init_proto::files::WriteRequest>>,
        ) -> Result<tonic::Response<virtax_init_proto::files::Entry>, Status> {
            let mut said = request.into_inner();
            loop {
                match said.message().await {
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        self.0.lock().unwrap().push("whole");
                        return Ok(tonic::Response::new(Default::default()));
                    }
                    Err(status) => {
                        self.0.lock().unwrap().push("failed");
                        return Err(status);
                    }
                }
            }
        }
    }

    async fn writing(writes: Writes) -> Channel {
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(virtax_init_proto::files::files_server::FilesServer::new(
                    writes,
                ))
                .serve_with_incoming(tokio_stream::once(Ok::<_, std::io::Error>(theirs))),
        );
        let ours = std::sync::Arc::new(std::sync::Mutex::new(Some(ours)));
        Endpoint::from_static("http://machine")
            .connect_with_connector(tower::service_fn(move |_: Uri| {
                let taken = ours.lock().ok().and_then(|mut held| held.take());
                async move {
                    taken
                        .map(TokioIo::new)
                        .ok_or_else(|| std::io::Error::other("one connection only"))
                }
            }))
            .await
            .expect("an in-memory connection")
    }

    fn write_piece(first: bool) -> Result<CallRequest, Status> {
        use prost::Message;
        let request = virtax_init_proto::files::WriteRequest {
            path: b"/tmp/f".to_vec(),
            bytes: (!first).then(|| virtax_init_proto::files::Chunk {
                bytes: vec![7; 1024],
            }),
            ..Default::default()
        };
        Ok(CallRequest {
            method: if first {
                "/virtax.files.Files/Write".into()
            } else {
                String::new()
            },
            said: Some(Characters {
                bytes: request.encode_to_vec(),
            }),
        })
    }

    /// What the vmm passes on to init ends only where its sender
    /// ended it. A stream that fails (here as a message too large fails it)
    /// fails the call to init, which sees it fail and takes nothing as whole,
    /// and the caller is answered with what the stream failed with. Init here
    /// is a plain tonic server, as an older init is: it refuses the cut write
    /// all the same.
    #[tokio::test]
    async fn a_stream_that_fails_on_its_way_to_init_fails_the_call_and_never_ends_it() {
        let writes = Writes::default();
        let channel = writing(writes.clone()).await;
        let said = tokio_stream::iter([
            write_piece(true),
            write_piece(false),
            Err(Status::out_of_range("decoded message length too large")),
        ]);
        let mut answers = call(channel, said)
            .await
            .expect("the call is made")
            .into_inner();
        let first = answers.next().await.expect("an answer");
        assert_eq!(
            first.map(|_| ()).map_err(|status| status.code()),
            Err(tonic::Code::OutOfRange),
            "the caller hears what the stream failed with"
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while writes.0.lock().unwrap().is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("init hears of the call's end");
        assert_eq!(
            *writes.0.lock().unwrap(),
            ["failed"],
            "init never took it as whole"
        );

        let writes = Writes::default();
        let channel = writing(writes.clone()).await;
        let said = tokio_stream::iter([write_piece(true), write_piece(false)]);
        let mut answers = call(channel, said)
            .await
            .expect("the call is made")
            .into_inner();
        while let Some(answer) = answers.next().await {
            answer.expect("a stream that ends is a whole write");
        }
        assert_eq!(*writes.0.lock().unwrap(), ["whole"]);
    }
}

#[cfg(test)]
mod paused_tests {
    //! Issue 2446: what is open into a machine waits while it is paused; the
    //! connection's watch still finds an init that is silent while its
    //! machine runs.

    use super::*;

    /// Init in memory, behind an IO that stands still, neither reading nor
    /// writing, while `frozen` says so: as a paused machine's init does.
    pub(super) struct Frozen {
        inner: tokio::io::DuplexStream,
        frozen: tokio::sync::watch::Receiver<bool>,
        thawed: Option<Pin<Box<dyn std::future::Future<Output = ()> + Send>>>,
    }

    impl Frozen {
        fn still(&mut self, cx: &mut std::task::Context<'_>) -> bool {
            if !*self.frozen.borrow() {
                self.thawed = None;
                return false;
            }
            let thawed = self.thawed.get_or_insert_with(|| {
                let mut frozen = self.frozen.clone();
                Box::pin(async move {
                    let _ = frozen.wait_for(|frozen| !frozen).await;
                })
            });
            match thawed.as_mut().poll(cx) {
                std::task::Poll::Ready(()) => {
                    self.thawed = None;
                    false
                }
                std::task::Poll::Pending => true,
            }
        }
    }

    impl tonic::transport::server::Connected for Frozen {
        type ConnectInfo = ();

        fn connect_info(&self) -> Self::ConnectInfo {}
    }

    impl tokio::io::AsyncRead for Frozen {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            if self.still(cx) {
                return std::task::Poll::Pending;
            }
            Pin::new(&mut self.inner).poll_read(cx, buf)
        }
    }

    impl tokio::io::AsyncWrite for Frozen {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            if self.still(cx) {
                return std::task::Poll::Pending;
            }
            Pin::new(&mut self.inner).poll_write(cx, buf)
        }

        fn poll_flush(
            mut self: Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            if self.still(cx) {
                return std::task::Poll::Pending;
            }
            Pin::new(&mut self.inner).poll_flush(cx)
        }

        fn poll_shutdown(
            mut self: Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            Pin::new(&mut self.inner).poll_shutdown(cx)
        }
    }

    /// `inner` as init's end of a connection, standing still while `frozen`
    /// says so.
    pub(super) fn still(
        inner: tokio::io::DuplexStream,
        frozen: tokio::sync::watch::Receiver<bool>,
    ) -> Frozen {
        Frozen {
            inner,
            frozen,
            thawed: None,
        }
    }

    /// A machine's connection to its init in memory: `freeze` stops init,
    /// `pause` says the machine is held paused.
    struct Machine {
        watched: Watched,
        freeze: tokio::sync::watch::Sender<bool>,
        pause: tokio::sync::watch::Sender<bool>,
    }

    fn machine() -> Machine {
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let freeze = tokio::sync::watch::Sender::new(false);
        let theirs = Frozen {
            inner: theirs,
            frozen: freeze.subscribe(),
            thawed: None,
        };
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(virtax_init_proto::init::root_server::RootServer::new(
                    tests::Long(3),
                ))
                .serve_with_incoming(tokio_stream::once(Ok::<_, std::io::Error>(theirs))),
        );
        let ours = std::sync::Arc::new(std::sync::Mutex::new(Some(ours)));
        let pause = tokio::sync::watch::Sender::new(false);
        let watched = watched(
            move || {
                let taken = lock(&ours).take();
                Box::pin(async move {
                    taken.ok_or_else(|| std::io::Error::other("one connection only"))
                })
            },
            pause.subscribe(),
        );
        Machine {
            watched,
            freeze,
            pause,
        }
    }

    async fn which(channel: Channel) -> Result<Vec<u8>, Status> {
        use prost::Message;
        tests::asked(
            channel,
            "/virtax.init.Root/Which",
            virtax_init_proto::init::WhichRequest {}.encode_to_vec(),
        )
        .await
    }

    /// A call open across a pause of two minutes, longer than the silence
    /// that cuts a running machine's connection, waits, and is answered after
    /// the resume: a pause counts nothing.
    #[tokio::test(start_paused = true)]
    async fn a_call_open_across_a_pause_longer_than_the_bound_is_answered_after_the_resume() {
        let machine = machine();
        let first = which(machine.watched.channel())
            .await
            .expect("init answers");
        machine.pause.send_replace(true);
        machine.freeze.send_replace(true);
        let open = tokio::spawn(which(machine.watched.channel()));
        tokio::time::sleep(std::time::Duration::from_secs(120)).await;
        assert!(
            !open.is_finished(),
            "the call waits while the machine is paused"
        );
        machine.freeze.send_replace(false);
        machine.pause.send_replace(false);
        let answered = open
            .await
            .expect("the call ends")
            .expect("answered after the resume");
        assert_eq!(answered, first);
        assert_eq!(
            which(machine.watched.channel())
                .await
                .expect("the connection is kept"),
            first
        );
    }

    /// An init silent for 12 s while its machine runs, as one whose
    /// processors get no time on a busy worker is, keeps its connection:
    /// the call open across the silence is answered after it (public 3183).
    #[tokio::test(start_paused = true)]
    async fn a_call_open_across_a_silence_of_12_s_while_the_machine_runs_is_answered_after_it() {
        let machine = machine();
        let first = which(machine.watched.channel())
            .await
            .expect("init answers");
        machine.freeze.send_replace(true);
        let open = tokio::spawn(which(machine.watched.channel()));
        tokio::time::sleep(std::time::Duration::from_secs(12)).await;
        assert!(
            !open.is_finished(),
            "the call ends during a silence of 12 s"
        );
        machine.freeze.send_replace(false);
        let answered = open
            .await
            .expect("the call ends")
            .expect("answered after the silence");
        assert_eq!(answered, first);
    }

    /// A machine whose init answers everything `late`: what init writes
    /// reaches the vmm that long after it was written, steadily, while what
    /// the vmm writes reaches init at once.
    fn late_machine(late: std::time::Duration) -> Watched {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let (ours, near) = tokio::io::duplex(1 << 20);
        let (far, theirs) = tokio::io::duplex(1 << 20);
        let never = tokio::sync::watch::Sender::new(false);
        let theirs = Frozen {
            inner: theirs,
            frozen: never.subscribe(),
            thawed: None,
        };
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(virtax_init_proto::init::root_server::RootServer::new(
                    tests::Long(3),
                ))
                .serve_with_incoming(tokio_stream::once(Ok::<_, std::io::Error>(theirs))),
        );
        let (mut from_init, mut to_init) = tokio::io::split(far);
        let (mut from_vmm, mut to_vmm) = tokio::io::split(near);
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut from_vmm, &mut to_init).await;
        });
        let (timed, mut due) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut buffer = vec![0u8; 64 * 1024];
            loop {
                match from_init.read(&mut buffer).await {
                    Ok(0) | Err(_) => return,
                    Ok(read) => {
                        let at = tokio::time::Instant::now() + late;
                        if timed.send((at, buffer[..read].to_vec())).is_err() {
                            return;
                        }
                    }
                }
            }
        });
        tokio::spawn(async move {
            let _keep = never;
            while let Some((at, bytes)) = due.recv().await {
                tokio::time::sleep_until(at).await;
                if to_vmm.write_all(&bytes).await.is_err() {
                    return;
                }
            }
        });
        let ours = std::sync::Arc::new(std::sync::Mutex::new(Some(ours)));
        watched(
            move || {
                let taken = lock(&ours).take();
                Box::pin(async move {
                    taken.ok_or_else(|| std::io::Error::other("one connection only"))
                })
            },
            running(),
        )
    }

    /// An init that answers every ask late, 6 s after it was asked, past the
    /// ask's own 5 s but well within the minute, keeps its connection past a
    /// minute: what comes from it late is a sign that it is there.
    #[tokio::test(start_paused = true)]
    async fn an_init_that_answers_late_but_within_the_minute_keeps_its_connection() {
        let watched = late_machine(std::time::Duration::from_secs(6));
        let first = which(watched.channel()).await.expect("init answers");
        tokio::time::sleep(std::time::Duration::from_secs(90)).await;
        assert_eq!(
            which(watched.channel())
                .await
                .expect("the connection is kept: the test's connector opens no second one"),
            first
        );
    }

    /// An init from which nothing comes for a minute while its machine runs
    /// still has its connection cut, and the call on it ends: not before.
    #[tokio::test(start_paused = true)]
    async fn an_init_silent_while_its_machine_runs_has_its_connection_cut() {
        let machine = machine();
        which(machine.watched.channel())
            .await
            .expect("init answers");
        machine.freeze.send_replace(true);
        let open = tokio::spawn(which(machine.watched.channel()));
        tokio::time::sleep(std::time::Duration::from_secs(55)).await;
        assert!(!open.is_finished(), "cut before a minute of silence");
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        assert!(
            open.is_finished(),
            "cut within the silence and two asks of running time"
        );
        assert!(open.await.expect("the call ends").is_err());
    }
}

#[cfg(test)]
mod held_tests {
    //! Public 3186: a connection to init carries at most [`CALLS`] calls, and
    //! the watch's ask always has a stream beside them; what one call leaves
    //! unread of its answers holds no other call.

    use std::convert::Infallible;
    use std::future::Ready;
    use std::task::{Context, Poll};

    use tonic::codegen::http;

    use super::*;

    /// A call whose answer never ends: it stays open.
    const HOLD: &str = "/virtax.init.Init/Hold";
    /// A call answered 2 MiB in messages of 256 KiB: more than a stream's
    /// window at the vmm.
    const MUCH: &str = "/virtax.init.Init/Much";
    /// A call init refuses as unavailable, as it refuses a file's call into a
    /// machine that has not begun.
    const REFUSED: &str = "/virtax.init.Init/Refused";

    /// An answer's body: nothing, for good, or `left` messages of 256 KiB.
    struct Answer {
        left: Option<usize>,
    }

    impl http_body::Body for Answer {
        type Data = Bytes;
        type Error = Status;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Result<http_body::Frame<Bytes>, Status>>> {
            match self.left {
                None => Poll::Pending,
                Some(0) => {
                    let mut trailers = http::HeaderMap::new();
                    trailers.insert("grpc-status", http::HeaderValue::from_static("0"));
                    self.left = Some(usize::MAX);
                    Poll::Ready(Some(Ok(http_body::Frame::trailers(trailers))))
                }
                Some(usize::MAX) => Poll::Ready(None),
                Some(left) => {
                    self.left = Some(left - 1);
                    let length = 256 * 1024;
                    let mut message = vec![0u8; 5 + length];
                    message[1..5]
                        .copy_from_slice(&u32::try_from(length).unwrap_or(0).to_be_bytes());
                    Poll::Ready(Some(Ok(http_body::Frame::data(Bytes::from(message)))))
                }
            }
        }
    }

    /// Init in memory as these tests have it: [`HOLD`], [`MUCH`], and
    /// unimplemented for anything else, as the watch's ask is answered.
    #[derive(Clone)]
    struct Init;

    impl tonic::server::NamedService for Init {
        const NAME: &'static str = "virtax.init.Init";
    }

    impl tower::Service<http::Request<tonic::body::Body>> for Init {
        type Response = http::Response<tonic::body::Body>;
        type Error = Infallible;
        type Future = Ready<Result<Self::Response, Infallible>>;

        fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
            Poll::Ready(Ok(()))
        }

        fn call(&mut self, request: http::Request<tonic::body::Body>) -> Self::Future {
            let left = match request.uri().path() {
                HOLD => Some(None),
                MUCH => Some(Some(8)),
                _ => None,
            };
            if request.uri().path() == REFUSED {
                let refused = http::Response::builder()
                    .header("content-type", "application/grpc")
                    .header("grpc-status", "14")
                    .header("grpc-message", "the machine has not begun")
                    .body(tonic::body::Body::empty());
                return std::future::ready(Ok(refused.unwrap_or_default()));
            }
            let answer = match left {
                Some(left) => http::Response::builder()
                    .header("content-type", "application/grpc")
                    .body(tonic::body::Body::new(Answer { left })),
                None => http::Response::builder()
                    .header("content-type", "application/grpc")
                    .header("grpc-status", "12")
                    .body(tonic::body::Body::empty()),
            };
            std::future::ready(Ok(answer.unwrap_or_default()))
        }
    }

    /// A machine running this init, served as init serves: its stream bound
    /// and windows. `windowed`: the vmm's own windows on its connection, as
    /// built, or none, the client's defaults.
    fn machine(windowed: bool) -> Watched {
        use virtax_init_proto::windows;
        let (ours, theirs) = tokio::io::duplex(8 << 20);
        let never = tokio::sync::watch::Sender::new(false);
        let theirs = paused_tests::still(theirs, never.subscribe());
        std::mem::forget(never);
        tokio::spawn(
            tonic::transport::Server::builder()
                .initial_stream_window_size(windows::STREAM)
                .initial_connection_window_size(windows::CONNECTION)
                .max_concurrent_streams(windows::STREAMS)
                .add_service(Init)
                .add_service(virtax_init_proto::init::root_server::RootServer::new(
                    tests::Long(3),
                ))
                .serve_with_incoming(tokio_stream::once(Ok::<_, std::io::Error>(theirs))),
        );
        let ours = std::sync::Arc::new(std::sync::Mutex::new(Some(ours)));
        let connect = move || {
            let taken = lock(&ours).take();
            let opened: Opened<tokio::io::DuplexStream> = Box::pin(async move {
                taken.ok_or_else(|| std::io::Error::other("one connection only"))
            });
            opened
        };
        match windowed {
            true => watched(connect, running()),
            false => watched_with(connect, running(), Endpoint::from_static("http://machine")),
        }
    }

    fn asked(method: &str) -> impl Stream<Item = Result<CallRequest, Status>> + Send + 'static {
        tokio_stream::once(Ok(CallRequest {
            method: method.into(),
            said: None,
        }))
    }

    /// 1,024 calls open for 90 s, longer than a silent init is given, are all
    /// kept, and a 1,025th waits, and is answered once one of them ends.
    #[tokio::test(start_paused = true)]
    async fn a_connection_s_most_calls_are_kept_and_one_more_waits_for_one_to_end() {
        let watched = machine(true);
        let mut open = Vec::new();
        for _ in 0..CALLS {
            let answers = call_held(watched.channel(), watched.permits(), asked(HOLD), None)
                .await
                .expect("the call opens")
                .into_inner();
            open.push(answers);
        }
        // Longer than the minute after which a silent init's connection is
        // cut: the watch's ask is answered all along, beside the calls.
        tokio::time::sleep(std::time::Duration::from_secs(90)).await;
        let next = tokio::spawn(call_held(
            watched.channel(),
            watched.permits(),
            asked(MUCH),
            None,
        ));
        tokio::time::sleep(PING).await;
        assert!(
            !next.is_finished(),
            "one more waits while the most are open"
        );
        drop(open.pop());
        let mut answers = tokio::time::timeout(PING, next)
            .await
            .expect("answered once one ends")
            .expect("the call's task")
            .expect("one more is answered once one ends")
            .into_inner();
        let mut came = 0;
        while let Some(answer) = answers.next().await {
            came += answer.expect("an answer").bytes.len();
        }
        assert_eq!(came, 8 * 256 * 1024);
        for kept in &mut open {
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(1), kept.next())
                    .await
                    .is_err(),
                "a call open across the asks ended"
            );
        }
    }

    /// A machine with every call of its shared connection open still has
    /// its init library checked: the check goes on the machine's own.
    #[tokio::test]
    async fn the_library_is_checked_with_every_call_of_the_shared_connection_open() {
        use prost::Message;
        let mut connections = Connections::default();
        let (calls, permits) = connections.held(kind(HOLD), 1, || machine(true));
        let taken = std::sync::Arc::clone(&permits)
            .acquire_many_owned(u32::try_from(CALLS).unwrap_or(u32::MAX))
            .await
            .expect("every call of the shared connection");
        let which = "/virtax.init.Root/Which";
        let (own, own_permits) = connections.held(kind(which), 1, || machine(true));
        let said = tokio_stream::once(Ok(CallRequest {
            method: which.into(),
            said: Some(Characters {
                bytes: virtax_init_proto::init::WhichRequest {}.encode_to_vec(),
            }),
        }));
        let mut answers = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            call_held(own, own_permits, said, None),
        )
        .await
        .expect("the check does not wait behind the shared connection's calls")
        .expect("init answers which library it runs")
        .into_inner();
        let mut bytes = Vec::new();
        while let Some(answer) = answers.next().await {
            bytes.extend(answer.expect("an answer").bytes);
        }
        let answered =
            virtax_init_proto::init::WhichAnswer::decode(bytes.as_slice()).expect("an answer");
        assert_eq!(answered.library, "lll");
        drop((taken, calls));
    }

    /// A call waiting for a permit of a connection that is let go fails at
    /// once, in words that are no break, and the next connection is new and
    /// whole: nothing goes on over the old one outside its watch.
    #[tokio::test(start_paused = true)]
    async fn a_call_waiting_on_a_connection_let_go_fails_and_the_next_is_whole() {
        let mut connections = Connections::default();
        let (channel, permits) = connections.held(Kind::Calls, 1, || machine(true));
        let mut open = Vec::new();
        for _ in 0..CALLS {
            open.push(
                call_held(
                    channel.clone(),
                    std::sync::Arc::clone(&permits),
                    asked(HOLD),
                    None,
                )
                .await
                .expect("the call opens")
                .into_inner(),
            );
        }
        let waiting = tokio::spawn(call_held(
            channel.clone(),
            std::sync::Arc::clone(&permits),
            asked(MUCH),
            None,
        ));
        tokio::time::sleep(PING).await;
        assert!(!waiting.is_finished(), "it waits for a permit");
        assert!(
            connections.broke(Kind::Calls, 1),
            "the connection is let go"
        );
        let Err(failed) = tokio::time::timeout(PING, waiting)
            .await
            .expect("the waiter ends at once")
            .expect("its task")
        else {
            panic!("the waiter's call is made on a connection let go");
        };
        assert_eq!(
            failed.code(),
            tonic::Code::Unavailable,
            "answered as the calls open on that connection are when it breaks: {failed}"
        );
        assert_eq!(failed.message(), "init in the machine does not answer");
        assert!(let_go(&failed), "known for what it is");
        assert!(
            !failed_connection(&failed),
            "so the connection the next call opens is kept, not let go for it"
        );
        let (next, next_permits) = connections.held(Kind::Calls, 1, || machine(true));
        assert_eq!(
            next_permits.available_permits(),
            CALLS,
            "the next connection is whole"
        );
        let mut answers = call_held(next, next_permits, asked(MUCH), None)
            .await
            .expect("a call on the next connection")
            .into_inner();
        let mut came = 0;
        while let Some(answer) = answers.next().await {
            came += answer.expect("an answer").bytes.len();
        }
        assert_eq!(came, 8 * 256 * 1024);
        drop(open);
    }

    /// A call init answers unavailable is no failure of its connection: the
    /// connection and the calls open on it go on as they were. A connection
    /// that cannot be made is one.
    #[tokio::test]
    async fn a_status_init_answers_is_no_failure_of_the_connection() {
        let watched = machine(true);
        let mut open = call_held(watched.channel(), watched.permits(), asked(HOLD), None)
            .await
            .expect("a call opens")
            .into_inner();
        let Err(refused) =
            call_held(watched.channel(), watched.permits(), asked(REFUSED), None).await
        else {
            panic!("init refuses the call");
        };
        assert_eq!(refused.code(), tonic::Code::Unavailable);
        assert!(
            !failed_connection(&refused),
            "init's own answer: {refused:?}"
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), open.next())
                .await
                .is_err(),
            "the call open beside it goes on"
        );
        let mut answers = call_held(watched.channel(), watched.permits(), asked(MUCH), None)
            .await
            .expect("the connection still carries calls")
            .into_inner();
        let mut came = 0;
        while let Some(answer) = answers.next().await {
            came += answer.expect("an answer").bytes.len();
        }
        assert_eq!(came, 8 * 256 * 1024);

        let unreachable = watched_with(
            || {
                let opened: Opened<tokio::io::DuplexStream> =
                    Box::pin(async { Err(std::io::Error::other("nothing listens")) });
                opened
            },
            running(),
            Endpoint::from_static("http://machine"),
        );
        let Err(failed) = call_held(
            unreachable.channel(),
            unreachable.permits(),
            asked(HOLD),
            None,
        )
        .await
        else {
            panic!("a call on a connection that cannot be made fails");
        };
        assert!(
            failed_connection(&failed),
            "the connection's own failure: {failed:?}"
        );
    }

    /// Calls whose answers nobody reads, more of them than a stream's window
    /// each, hold no other call: another on the same connection is answered.
    #[tokio::test]
    async fn answers_nobody_reads_hold_no_other_call_on_the_connection() {
        answers_nobody_reads(true).await;
    }

    async fn answers_nobody_reads(windowed: bool) {
        let watched = machine(windowed);
        let mut unread = Vec::new();
        for _ in 0..8 {
            unread.push(
                call_held(watched.channel(), watched.permits(), asked(MUCH), None)
                    .await
                    .expect("the call opens"),
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let mut answers = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            call_held(watched.channel(), watched.permits(), asked(MUCH), None),
        )
        .await
        .expect("another call opens")
        .expect("another call is answered")
        .into_inner();
        let came = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut came = 0;
            while let Some(answer) = answers.next().await {
                came += answer.expect("an answer").bytes.len();
            }
            came
        })
        .await
        .expect("another call's answers come though the others' are unread");
        assert_eq!(came, 8 * 256 * 1024);
        drop(unread);
    }
}
