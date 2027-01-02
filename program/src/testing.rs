use std::hash::{BuildHasher, RandomState};
use std::net::Ipv4Addr;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use tonic::transport::{Channel, Endpoint, Uri};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(50);

pub fn loopback() -> Ipv4Addr {
    let [_, b, c, d, ..] = RandomState::new()
        .hash_one(std::process::id())
        .to_le_bytes();
    Ipv4Addr::new(127, b, c, d.max(1))
}

pub struct Running {
    child: Option<Child>,
}

impl Running {
    pub fn start(program: &str, arguments: &[&str]) -> Self {
        Self::start_with(program, arguments, &[])
    }

    pub fn start_with(program: &str, arguments: &[&str], environment: &[(&str, &str)]) -> Self {
        Self::spawn(
            Command::new(program).envs(environment.iter().copied()),
            program,
            arguments,
        )
    }

    pub fn start_alone(program: &str, arguments: &[&str]) -> Self {
        Self::spawn(Command::new(program).env_clear(), program, arguments)
    }

    fn spawn(command: &mut Command, program: &str, arguments: &[&str]) -> Self {
        let child = command
            .args(arguments)
            .spawn()
            .unwrap_or_else(|error| panic!("cannot start {program}: {error}"));
        Self { child: Some(child) }
    }

    pub async fn stop(mut self) -> ExitStatus {
        let mut child = self.child.take().expect("the program is running");
        let pid = Pid::from_raw(i32::try_from(child.id()).expect("a pid fits in i32"));
        kill(pid, Signal::SIGTERM).expect("the program takes a signal");
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait().expect("the program can be waited for") {
                return status;
            }
            assert!(started.elapsed() < PATIENCE, "the program did not stop");
            tokio::time::sleep(PAUSE).await;
        }
    }

    /// The program's process id, while it runs.
    pub fn id(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    pub fn exited(&mut self) -> Option<ExitStatus> {
        self.child
            .as_mut()
            .and_then(|child| child.try_wait().expect("the program can be waited for"))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub async fn tcp(running: &mut Running, at: impl std::fmt::Display) -> Channel {
    let endpoint = Endpoint::from_shared(format!("http://{at}")).expect("a valid address");
    patiently(running, || endpoint.connect()).await
}

pub async fn unix(running: &mut Running, at: &Path) -> Channel {
    let at = at.to_owned();
    patiently(running, || {
        let at = at.clone();
        async move {
            Endpoint::from_static("http://localhost")
                .connect_with_connector(tower::service_fn(move |_: Uri| {
                    let at = at.clone();
                    async move {
                        tokio::net::UnixStream::connect(at)
                            .await
                            .map(hyper_util::rt::TokioIo::new)
                    }
                }))
                .await
        }
    })
    .await
}

async fn patiently<F, T, E>(running: &mut Running, mut connect: impl FnMut() -> F) -> T
where
    F: Future<Output = Result<T, E>>,
{
    let started = Instant::now();
    loop {
        if let Ok(connected) = connect().await {
            return connected;
        }
        if let Some(status) = running.exited() {
            panic!("the program exited before it listened: {status}");
        }
        assert!(started.elapsed() < PATIENCE, "the program never listened");
        tokio::time::sleep(PAUSE).await;
    }
}

pub fn unimplemented<T: std::fmt::Debug>(answer: Result<T, tonic::Status>) {
    match answer {
        Err(status) => assert_eq!(status.code(), tonic::Code::Unimplemented, "{status:?}"),
        Ok(answer) => panic!("expected UNIMPLEMENTED, got {answer:?}"),
    }
}

/// A relay between two ends on loopback, standing for the network between
/// two hosts: every connection made to it is passed on to `to`, bytes both
/// ways, until [`Relay::silence`]. Silenced, a connection passes nothing more
/// either way and stays open, as one to a host that lost power or a program
/// held still does; connections made after are passed on as before.
pub struct Relay {
    pub at: std::net::SocketAddr,
    made: std::sync::Arc<std::sync::atomic::AtomicU64>,
    silenced_below: std::sync::Arc<std::sync::atomic::AtomicU64>,
    stop: tokio_util::sync::CancellationToken,
}

impl Relay {
    /// A relay on loopback to `to`.
    pub async fn to(to: std::net::SocketAddr) -> Self {
        Self::listening((loopback(), 0).into(), to).await
    }

    /// A relay listening at `at` to `to`.
    pub async fn listening(at: std::net::SocketAddr, to: std::net::SocketAddr) -> Self {
        use std::sync::atomic::Ordering;
        let listener = tokio::net::TcpListener::bind(at)
            .await
            .expect("the relay listens");
        let at = listener.local_addr().expect("the relay's address");
        let made = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let silenced_below = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let stop = tokio_util::sync::CancellationToken::new();
        {
            let (made, silenced_below, stop) = (made.clone(), silenced_below.clone(), stop.clone());
            tokio::spawn(async move {
                loop {
                    let accepted = tokio::select! {
                        () = stop.cancelled() => return,
                        accepted = listener.accept() => accepted,
                    };
                    let Ok((from, _)) = accepted else { continue };
                    let Ok(onward) = tokio::net::TcpStream::connect(to).await else {
                        continue;
                    };
                    let _ = from.set_nodelay(true);
                    let _ = onward.set_nodelay(true);
                    let id = made.fetch_add(1, Ordering::SeqCst);
                    let (from_read, from_write) = from.into_split();
                    let (onward_read, onward_write) = onward.into_split();
                    for (read, write) in [(from_read, onward_write), (onward_read, from_write)] {
                        let (silenced_below, stop) = (silenced_below.clone(), stop.clone());
                        tokio::spawn(async move {
                            tokio::select! {
                                () = stop.cancelled() => {}
                                () = pass(read, write, id, &silenced_below) => {}
                            }
                        });
                    }
                }
            });
        }
        Self {
            at,
            made,
            silenced_below,
            stop,
        }
    }

    /// Every connection made so far passes nothing more and stays open.
    pub fn silence(&self) {
        use std::sync::atomic::Ordering;
        self.silenced_below
            .store(self.made.load(Ordering::SeqCst), Ordering::SeqCst);
    }

    /// How many connections were made through the relay.
    pub fn connections(&self) -> u64 {
        self.made.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

/// Passes what `read` gives to `write` until the connection `id` is
/// silenced; then holds both, passing nothing, until the relay stops.
async fn pass(
    mut read: tokio::net::tcp::OwnedReadHalf,
    mut write: tokio::net::tcp::OwnedWriteHalf,
    id: u64,
    silenced_below: &std::sync::atomic::AtomicU64,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let silenced = || id < silenced_below.load(std::sync::atomic::Ordering::SeqCst);
    let mut buffer = vec![0u8; 64 << 10];
    loop {
        if silenced() {
            break;
        }
        let read_now = tokio::select! {
            read = read.read(&mut buffer) => read,
            () = async {
                while !silenced() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            } => break,
        };
        let Ok(count) = read_now else { return };
        if count == 0 || silenced() {
            if count == 0 {
                let _ = write.shutdown().await;
                return;
            }
            break;
        }
        if write.write_all(&buffer[..count]).await.is_err() {
            return;
        }
    }
    let _held = (read, write);
    std::future::pending::<()>().await;
}

/// Registers, once for the whole test binary, a dispatcher beside every test's
/// own capture of log lines: called before a test sets its capture. tracing
/// caches a callsite's interest at its first hit, and while one dispatcher
/// alone is registered it asks only the hitting thread's own: another test's
/// thread, with no capture, that reaches a callsite first while one capture
/// lives makes it "never", and that capture misses every line from it. With
/// this one registered as well, a first hit asks every capture that lives.
pub fn every_callsite_seen() {
    std::sync::LazyLock::force(&KEEPER);
}

static KEEPER: std::sync::LazyLock<tracing::Dispatch> =
    std::sync::LazyLock::new(|| tracing::Dispatch::new(Keeper));

/// The keeper's subscriber: interested in every callsite, so that each is
/// asked of the thread's own dispatcher, and enabling nothing itself.
struct Keeper;

impl tracing::Subscriber for Keeper {
    fn register_callsite(
        &self,
        _: &'static tracing::Metadata<'static>,
    ) -> tracing::subscriber::Interest {
        tracing::subscriber::Interest::sometimes()
    }

    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        false
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, _: &tracing::Event<'_>) {}

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}
