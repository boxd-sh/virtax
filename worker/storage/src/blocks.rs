use std::collections::HashMap;
use std::fmt::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};
use sha2::{Digest, Sha256};
use tokio::io::unix::AsyncFd;
use tonic::transport::server::UdsConnectInfo;
use tonic::{Request, Response, Status};
use virtax_machine::{BlockName, MachineId, VolumeName};
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};

use crate::engine::{Disk, Engine, EngineError};
use crate::link::Link;
use crate::vhost;
use virtax_program::restarts::{Restarts, Said};

/// Says a line of a vmm's attach as the rule for restarts says it (`said`):
/// at info when it is said, with what was counted, and at debug when it is
/// only counted.
macro_rules! said_as {
    ($said:expr, $($arg:tt)+) => {
        match $said {
            Said::Each { untold: 0 } => tracing::info!($($arg)+),
            Said::Each { untold } => tracing::info!(untold, $($arg)+),
            Said::Since { restarts, over } => {
                tracing::info!(repeated = restarts, over_s = over.as_secs(), $($arg)+)
            }
            Said::Nothing => tracing::debug!($($arg)+),
        }
    };
}

/// Says a line of a session at info, or at debug where it is `quiet`: one
/// of a restart the rule for restarts only counts.
macro_rules! quietly {
    ($quiet:expr, $($arg:tt)+) => {
        match $quiet {
            true => tracing::debug!($($arg)+),
            false => tracing::info!($($arg)+),
        }
    };
}

const SOCKET_NAME: usize = 32;
const SOCKET_PATH: usize = 107;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Pid(i32);

impl std::fmt::Display for Pid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

struct Ending {
    stop: EventFd,
    stopped: AtomicBool,
    connection: Mutex<Option<UnixStream>>,
    channel: vhost::Channel,
    mapped: Arc<vhost::Mapped>,
}

impl Ending {
    fn end(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.mapped.let_go();
        if let Err(error) = self.stop.write(1) {
            tracing::error!(%error, "cannot stop serving a volume");
        }
        if let Some(connection) = locked(&self.connection).as_ref() {
            let _ = connection.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// Why a volume a vmm may still have is let go here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LetGo {
    /// Dropped: its machine stopped, was removed or left it.
    Dropped,
    /// Given up: it was released at a move's switch and another worker has
    /// it now; the vmm here is the one of a machine that left.
    GivenUp,
}

impl LetGo {
    /// How it is said when a vmm still has the volume: a drop under a vmm is
    /// worth a warning; a give-up under the vmm of a machine that moved is
    /// how every move ends here.
    fn said(self) -> (tracing::Level, &'static str) {
        match self {
            Self::Dropped => (
                tracing::Level::WARN,
                "the volume is dropped while a vmm has it; it is no longer served, and its vmm must attach again to have it back",
            ),
            Self::GivenUp => (
                tracing::Level::INFO,
                "the volume another worker has now is given up while the vmm of the machine that moved from here still has it; it is no longer served here",
            ),
        }
    }
}

struct Attachment {
    pid: Pid,
    /// The machine the vmm said it is of; none from a vmm of the build
    /// before.
    machine: Option<MachineId>,
    /// The vmm's own process, as a pidfd: it answers for that process alone,
    /// whatever has its pid later.
    process: OwnedFd,
    generation: u64,
    /// The number the last Attach of this vmm was answered, which a Detach
    /// names: a new one at every Attach, also by a vmm that has the volume.
    number: u64,
    ending: Arc<Ending>,
    /// Whether this attachment's lines are said at debug alone, as the rule
    /// for restarts only counted its attach.
    quiet: bool,
    thread: Option<JoinHandle<()>>,
    watcher: Option<tokio::task::AbortHandle>,
}

/// For a test: the next session of a volume named here to end waits, before
/// it removes its socket, until the test lets it go on, so that the test can
/// have the next session bind meanwhile; and says when it has gone past the
/// removal.
#[cfg(feature = "testing")]
pub mod removal_held {
    use std::sync::{Arc, Condvar, Mutex, PoisonError};
    use std::time::{Duration, Instant};

    #[derive(Default)]
    struct Marks {
        reached: bool,
        go: bool,
        done: bool,
    }

    /// The hold of one session's removal of its socket.
    #[derive(Default)]
    pub struct Held {
        marks: Mutex<Marks>,
        changed: Condvar,
    }

    impl Held {
        fn until(&self, within: Duration, mark: impl Fn(&Marks) -> bool) -> bool {
            let until = Instant::now() + within;
            let mut marks = self.marks.lock().unwrap_or_else(PoisonError::into_inner);
            while !mark(&marks) {
                let now = Instant::now();
                if now >= until {
                    return false;
                }
                marks = self
                    .changed
                    .wait_timeout(marks, until - now)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            true
        }

        fn set(&self, mark: impl FnOnce(&mut Marks)) {
            mark(&mut self.marks.lock().unwrap_or_else(PoisonError::into_inner));
            self.changed.notify_all();
        }

        /// Whether the session has ended and waits before its removal,
        /// within `within`.
        pub fn reached(&self, within: Duration) -> bool {
            self.until(within, |marks| marks.reached)
        }

        /// Lets the session go on to its removal.
        pub fn go(&self) {
            self.set(|marks| marks.go = true);
        }

        /// Whether the session has gone past its removal, within `within`.
        pub fn done(&self, within: Duration) -> bool {
            self.until(within, |marks| marks.done)
        }
    }

    static HELD: Mutex<Vec<(String, Arc<Held>)>> = Mutex::new(Vec::new());

    /// The test's side of a hold: dropped, as a test that fails half way
    /// drops it, it lets the session go on, and holds no later one.
    pub struct Hold {
        held: Arc<Held>,
    }

    impl Hold {
        /// The hold itself, to wait on from another thread.
        pub fn held(&self) -> Arc<Held> {
            Arc::clone(&self.held)
        }
    }

    impl std::ops::Deref for Hold {
        type Target = Held;

        fn deref(&self) -> &Held {
            &self.held
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            HELD.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|(_, held)| !Arc::ptr_eq(held, &self.held));
            self.held.go();
        }
    }

    /// The next session of `volume` to end waits before it removes its
    /// socket, until the hold answered lets it go on or is dropped.
    pub fn before_removal(volume: &str) -> Hold {
        let held = Arc::new(Held::default());
        HELD.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((volume.to_owned(), Arc::clone(&held)));
        Hold { held }
    }

    /// Waits, for a session of `volume` held here, until the test lets it
    /// go on: answers the hold, to be said done past the removal.
    pub(super) fn reached(volume: &str) -> Option<Arc<Held>> {
        let held = {
            let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
            let at = held.iter().position(|(of, _)| of == volume);
            at.map(|at| held.remove(at).1)
        }?;
        held.set(|marks| marks.reached = true);
        // Bounded only so that a test that never lets it go does not hold
        // the session for good.
        held.until(Duration::from_secs(3600), |marks| marks.go);
        Some(held)
    }

    pub(super) fn done(held: &Held) {
        held.set(|marks| marks.done = true);
    }
}

/// How long a stop waits for the serving threads of all its attachments.
pub const SERVED: Duration = Duration::from_secs(5);

impl Attachment {
    fn end(self) {
        self.ending.end();
        self.wait(Instant::now() + SERVED);
    }

    /// Waits until `until` for its serving thread, once its ending is told;
    /// a thread still working then is left to end by itself.
    fn wait(mut self, until: Instant) {
        if let Some(thread) = self.thread.take() {
            while !thread.is_finished() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            match thread.is_finished() {
                true => {
                    let _ = thread.join();
                }
                false => {
                    tracing::warn!(pid = %self.pid, "the volume's serving thread still waits for requests in flight; the machine's memory is let go and the thread is left to end by itself")
                }
            }
        }
    }
}

impl Drop for Attachment {
    fn drop(&mut self) {
        if let Some(watcher) = self.watcher.take() {
            watcher.abort();
        }
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Inner {
    engine: Arc<Engine>,
    link: Arc<Link>,
    watcher: Arc<vhost::Watcher>,
    vhost: PathBuf,
    queues: u16,
    attached: Mutex<HashMap<VolumeName, Attachment>>,
    /// Each volume's writes on their way to its disk, shared by its sessions.
    landing: Mutex<HashMap<VolumeName, Arc<vhost::Landing>>>,
    generations: AtomicU64,
    changing: tokio::sync::Mutex<()>,
    /// Whose socket is at each volume's path: the generation of the session
    /// that bound it. A socket is bound and removed only under this lock, so
    /// a session that ends removes its own socket and never one a later
    /// session of the volume bound at the same path.
    sockets: Mutex<HashMap<VolumeName, u64>>,
    /// How many times each volume was let go of here (dropped, given up or
    /// let go as removed), counted with `attached` held: an attach registers
    /// its attachment only if none came since it began, so that no vmm is
    /// served a volume let go of while its attach was under way.
    let_gos: Mutex<HashMap<VolumeName, u64>>,
    /// The attaches of each volume by each vmm, as a machine that restarts
    /// itself makes them, said by the rule for restarts; kept while one came
    /// within its minute.
    restarts: Mutex<HashMap<(VolumeName, Pid), Attaches>>,
}

/// The attaches of one volume by one vmm, as the rule for restarts says them.
#[derive(Default)]
struct Attaches {
    restarts: Restarts,
    /// That vmm's process, as a pidfd: once it is gone, a new vmm given its
    /// pid is not taken for it.
    process: Option<OwnedFd>,
    /// Whether the last was only counted: what its session and its detach
    /// write is said at debug alone, also once the attachment is gone.
    quiet: bool,
}

impl Inner {
    /// An attach of `volume` by the vmm `pid`: what is said of it, by the
    /// rule for restarts. What is kept of a volume and a vmm with no attach
    /// for a minute goes, its attaches not yet said said first.
    fn attaching(&self, volume: &VolumeName, pid: Pid) -> Said {
        let process = pidfd(pid).ok();
        attached_at(
            &mut locked(&self.restarts),
            volume,
            pid,
            process,
            Instant::now(),
        )
    }

    /// Whether the last attach of `volume` by `pid` was only counted.
    fn quiet(&self, volume: &VolumeName, pid: Pid) -> bool {
        locked(&self.restarts)
            .get(&(volume.clone(), pid))
            .is_some_and(|attaches| attaches.quiet)
    }

    /// Says the attaches of `volume` by `pid` counted and not yet said, as
    /// the vmm is gone.
    fn untold(&self, volume: &VolumeName, pid: Pid) {
        let attaches = locked(&self.restarts).remove(&(volume.clone(), pid));
        if let Some(mut attaches) = attaches {
            said_untold(volume, pid, attaches.restarts.untold());
        }
    }

    /// How many times `volume` was let go of here so far.
    fn let_gos(&self, volume: &VolumeName) -> u64 {
        locked(&self.let_gos).get(volume).copied().unwrap_or(0)
    }
    /// The volume's count of writes on their way to its disk, kept while a
    /// session of it may still have one: one for every session of it.
    fn landing_of(&self, volume: &VolumeName) -> Arc<vhost::Landing> {
        let mut landing = locked(&self.landing);
        landing.retain(|_, held| Arc::strong_count(held) > 1);
        Arc::clone(landing.entry(volume.clone()).or_default())
    }

    fn release(&self, volume: &VolumeName, generation: u64) -> Option<Attachment> {
        let mut attached = locked(&self.attached);
        match attached.get(volume) {
            Some(attachment) if attachment.generation == generation => attached.remove(volume),
            _ => None,
        }
    }
}

pub struct Blocks {
    inner: Arc<Inner>,
}

impl Blocks {
    pub fn open_count(&self) -> u64 {
        locked(&self.inner.attached).len() as u64
    }
}

#[derive(Debug, thiserror::Error)]
enum Cause {
    #[error("the storage server is stopping")]
    Stopping,
    #[error("the socket's path is too long for a unix socket: {0}")]
    LongPath(String),
    #[error(transparent)]
    Io(std::io::Error),
    #[error(transparent)]
    Engine(EngineError),
}

#[derive(Debug, thiserror::Error)]
enum Refused {
    #[error("no such volume")]
    NoSuchVolume,
    #[error("the volume cannot be served now")]
    CannotServe(#[source] Cause),
    #[error("the caller cannot be told apart from other programs on the worker")]
    UnknownCaller,
    #[error("its disk {volume} is served here to machine {machine}, which still runs")]
    Attached {
        volume: VolumeName,
        machine: MachineId,
    },
}

impl From<Cause> for Refused {
    fn from(cause: Cause) -> Self {
        Self::CannotServe(cause)
    }
}

fn io(error: std::io::Error) -> Refused {
    Refused::CannotServe(Cause::Io(error))
}

impl Refused {
    fn status(&self, volume: &VolumeName) -> Status {
        let volume = volume.as_str().to_owned();
        match self {
            Self::NoSuchVolume => virtax_program::failure(
                tonic::Code::NotFound,
                self,
                "virtax.storage.NoSuchVolume",
                &crate::NoSuchVolume { volume },
            ),
            Self::CannotServe(cause) => {
                tracing::warn!(%volume, %cause, "a volume cannot be served");
                virtax_program::failure(
                    tonic::Code::Unavailable,
                    self,
                    "virtax.storage.CannotServe",
                    &crate::CannotServe { volume },
                )
            }
            Self::Attached { machine, .. } => virtax_program::failure(
                tonic::Code::FailedPrecondition,
                self,
                "virtax.storage.VolumeAttached",
                &crate::VolumeAttached {
                    volume,
                    machine: machine.to_string(),
                },
            ),
            Self::UnknownCaller => virtax_program::failure(
                tonic::Code::PermissionDenied,
                self,
                "virtax.storage.UnknownCaller",
                &crate::UnknownCaller {},
            ),
        }
    }
}

fn peer<T>(request: &Request<T>) -> Result<Pid, Refused> {
    request
        .extensions()
        .get::<UdsConnectInfo>()
        .and_then(|info| info.peer_cred)
        .and_then(|credentials| credentials.pid())
        .map(Pid)
        .ok_or(Refused::UnknownCaller)
}

pub fn socket_name(volume: &VolumeName) -> String {
    let digest = Sha256::digest(volume.as_str().as_bytes());
    let mut name = String::with_capacity(SOCKET_NAME + 5);
    for byte in &digest[..SOCKET_NAME / 2] {
        let _ = write!(name, "{byte:02x}");
    }
    name.push_str(".sock");
    name
}

pub fn socket(vhost: &Path, volume: &VolumeName) -> PathBuf {
    vhost.join(socket_name(volume))
}

/// Whether the process of pidfd `process` still runs: a vmm whose end the
/// watcher has not seen yet holds nothing. A pidfd is readable once its
/// process has ended.
fn alive(process: &OwnedFd) -> bool {
    let mut asked = libc::pollfd {
        fd: process.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one pollfd, owned here for the call, and no wait.
    let ready = unsafe { libc::poll(&raw mut asked, 1, 0) };
    !(ready > 0 && asked.revents & libc::POLLIN != 0)
}

fn pidfd(pid: Pid) -> std::io::Result<OwnedFd> {
    // SAFETY: pidfd_open takes a pid and flags and returns a new descriptor or -1.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid.0, 0) };
    match i32::try_from(fd) {
        Ok(fd) if fd >= 0 => {
            // SAFETY: the kernel just returned this descriptor, and nothing else owns it.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        }
        _ => Err(std::io::Error::last_os_error()),
    }
}

impl Blocks {
    pub fn new(
        engine: Arc<Engine>,
        link: Arc<Link>,
        watcher: Arc<vhost::Watcher>,
        vhost: PathBuf,
        queues: u16,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                engine,
                link,
                watcher,
                vhost,
                queues,
                attached: Mutex::new(HashMap::new()),
                landing: Mutex::new(HashMap::new()),
                generations: AtomicU64::new(started_numbering()),
                changing: tokio::sync::Mutex::new(()),
                sockets: Mutex::new(HashMap::new()),
                let_gos: Mutex::new(HashMap::new()),
                restarts: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn stop(&self) {
        let all: Vec<Attachment> = locked(&self.inner.attached)
            .drain()
            .map(|(_, a)| a)
            .collect();
        // Every attachment is told to end first, then all are waited for
        // within one bound, so however many are stuck the stop waits once.
        for attachment in &all {
            attachment.ending.end();
        }
        let until = Instant::now() + SERVED;
        for attachment in all {
            attachment.wait(until);
        }
    }

    /// How many queues of `volume`'s vmm run now, taking requests: none
    /// when no vmm has it.
    pub fn rings(&self, volume: &VolumeName) -> usize {
        locked(&self.inner.attached)
            .get(volume)
            .map_or(0, |attachment| attachment.ending.mapped.rings())
    }

    pub fn let_go(&self, volume: &VolumeName, why: LetGo) {
        let attachment = {
            let mut attached = locked(&self.inner.attached);
            *locked(&self.inner.let_gos)
                .entry(volume.clone())
                .or_default() += 1;
            attached.remove(volume)
        };
        if let Some(attachment) = attachment {
            let (level, said) = why.said();
            match level {
                tracing::Level::WARN => tracing::warn!(%volume, pid = %attachment.pid, "{said}"),
                _ => tracing::info!(%volume, pid = %attachment.pid, "{said}"),
            }
            attachment.end();
        }
    }

    pub fn grown(&self, volume: &VolumeName) {
        let ending = locked(&self.inner.attached)
            .get(volume)
            .map(|attachment| attachment.ending.clone());
        let Some(ending) = ending else {
            return;
        };
        match ending.channel.config_changed() {
            Ok(true) => tracing::info!(%volume, "the vmm is told that the volume grew"),
            Ok(false) => {
                tracing::warn!(%volume, "the vmm gave no channel to be told on; its machine sees the new size once it reads the disk's configuration again")
            }
            Err(error) => {
                tracing::warn!(%volume, %error, "the vmm cannot be told that the volume grew")
            }
        }
    }

    /// Serves `volume` to the vmm `pid` and answers the attachment's number:
    /// never 0, and greater than any answered before, also by this storage
    /// server before it was started again. A vmm that has the volume already
    /// keeps its link and gets a new number, so that a Detach of the number it
    /// had, still on its way, lets go of nothing.
    async fn attach(
        &self,
        pid: Pid,
        machine: Option<MachineId>,
        volume: VolumeName,
        block: BlockName,
    ) -> Result<u64, Refused> {
        let let_gos = self.inner.let_gos(&volume);
        let let_go_since = || self.inner.let_gos(&volume) != let_gos;
        let engine = self.inner.engine.clone();
        let warming = volume.clone();
        let disk = tokio::task::spawn_blocking(move || engine.warm(&warming))
            .await
            .map_err(|_| Cause::Stopping)?
            .map_err(|error| match error {
                EngineError::NoSuchVolume(_) => Refused::NoSuchVolume,
                EngineError::Unanswered(_) | EngineError::Stopped => Cause::Stopping.into(),
                other => Cause::Engine(other).into(),
            })?;
        #[cfg(feature = "testing")]
        paused::reached(volume.as_str()).await;
        let _changing = self.inner.changing.lock().await;
        if let_go_since() {
            tracing::info!(%volume, %pid, "the volume was let go of here while the vmm's attach was under way: it is not served");
            return Err(Refused::NoSuchVolume);
        }
        let said = self.inner.attaching(&volume, pid);
        let earlier = {
            let mut attached = locked(&self.inner.attached);
            match attached.get_mut(&volume) {
                Some(attachment) if attachment.pid == pid => {
                    attachment.number = self.inner.generations.fetch_add(1, Ordering::Relaxed) + 1;
                    said_as!(said, %volume, %pid, attachment = attachment.number, "the vmm attaches again: the same link is served under a new number");
                    return Ok(attachment.number);
                }
                Some(attachment) => {
                    if let (Some(holding), Some(asking)) = (&attachment.machine, &machine)
                        && holding != asking
                        && alive(&attachment.process)
                    {
                        tracing::warn!(%volume, earlier = %attachment.pid, machine = %holding, %pid, asking = %asking, "a vmm of another machine asks for a volume a live vmm here has: it is refused, and the volume stays where it is");
                        return Err(Refused::Attached {
                            volume: volume.clone(),
                            machine: holding.clone(),
                        });
                    }
                    attached.remove(&volume)
                }
                None => None,
            }
        };
        if let Some(earlier) = earlier {
            tracing::info!(%volume, earlier = %earlier.pid, %pid, "another vmm takes the volume");
            tokio::task::spawn_blocking(move || earlier.end())
                .await
                .map_err(|_| Cause::Stopping)?;
        }
        let process = pidfd(pid).map_err(io)?;
        let kept = process.try_clone().map_err(io)?;
        let generation = self.inner.generations.fetch_add(1, Ordering::Relaxed);
        let path = socket(&self.inner.vhost, &volume);
        if path.as_os_str().len() > SOCKET_PATH {
            return Err(Cause::LongPath(path.display().to_string()).into());
        }
        std::fs::create_dir_all(&self.inner.vhost).map_err(io)?;
        let listener = {
            let mut sockets = locked(&self.inner.sockets);
            match std::fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(io(error));
                }
                _ => {}
            }
            let listener = UnixListener::bind(&path).map_err(io)?;
            sockets.insert(volume.clone(), generation);
            listener
        };
        listener.set_nonblocking(true).map_err(io)?;
        let ending = Arc::new(Ending {
            stop: EventFd::new(EFD_NONBLOCK).map_err(io)?,
            stopped: AtomicBool::new(false),
            connection: Mutex::new(None),
            channel: vhost::Channel::default(),
            mapped: Arc::new(
                vhost::Mapped::of_volume(self.inner.landing_of(&volume))
                    .said(volume.as_str(), !said.each()),
            ),
        });
        let held = disk.held();
        let serving = Serving {
            inner: self.inner.clone(),
            volume: volume.clone(),
            block,
            pid,
            generation,
            disk,
            listener,
            path,
            ending: ending.clone(),
            quiet: !said.each(),
        };
        let thread = std::thread::Builder::new()
            .name("virtax-blk".into())
            .spawn(move || serving.run())
            .map_err(io)?;
        let watcher = watch(self.inner.clone(), volume.clone(), generation, process);
        let attachment = Attachment {
            pid,
            machine,
            process: kept,
            generation,
            number: generation + 1,
            ending,
            quiet: !said.each(),
            thread: Some(thread),
            watcher: Some(watcher),
        };
        let refused = {
            let mut attached = locked(&self.inner.attached);
            match let_go_since() {
                true => Some(attachment),
                false => {
                    attached.insert(volume.clone(), attachment);
                    None
                }
            }
        };
        if let Some(attachment) = refused {
            tracing::info!(%volume, %pid, "the volume was let go of here while the vmm's attach was under way: what was begun for it ends, and it is not served");
            tokio::task::spawn_blocking(move || attachment.end())
                .await
                .map_err(|_| Cause::Stopping)?;
            return Err(Refused::NoSuchVolume);
        }
        said_as!(said, %volume, %pid, attachment = generation + 1, "attached");
        self.inner
            .link
            .attached_unsaid(&volume, self.inner.engine.live_of(&volume), held);
        Ok(generation + 1)
    }

    /// Lets go of the attachment numbered `named` of `volume` (its current
    /// one for 0), and answers whether a later attachment had superseded the
    /// one named, which is then left as it is.
    async fn detach(&self, pid: Pid, volume: VolumeName, named: u64) -> Result<bool, Refused> {
        let _changing = self.inner.changing.lock().await;
        let attachment = {
            let mut attached = locked(&self.inner.attached);
            let current = attached.get(&volume).map(|attachment| attachment.number);
            if named != 0 && current != Some(named) {
                quietly!(self.inner.quiet(&volume, pid), %volume, %pid, named, ?current, "a detach of an attachment a later one superseded lets nothing go");
                return Ok(true);
            }
            match attached.get(&volume) {
                Some(attachment) if attachment.pid == pid => attached.remove(&volume),
                _ => None,
            }
        }
        .ok_or(Refused::NoSuchVolume)?;
        let quiet = attachment.quiet;
        tokio::task::spawn_blocking(move || attachment.end())
            .await
            .map_err(|_| Cause::Stopping)?;
        quietly!(quiet, %volume, %pid, "detached");
        if let Some(disk) = self.inner.engine.disk(&volume) {
            disk.log_chunks_quietly(quiet);
        }
        Ok(false)
    }
}

/// An attach of `volume` by `pid` (its process, `process`) at `now`, kept in
/// `restarts`: what is said of it. What is kept of a volume and a vmm with no
/// attach for a minute, or whose vmm is gone, goes first, its attaches not
/// yet said said: a new vmm given a gone one's pid counts afresh.
fn attached_at(
    restarts: &mut HashMap<(VolumeName, Pid), Attaches>,
    volume: &VolumeName,
    pid: Pid,
    process: Option<OwnedFd>,
    now: Instant,
) -> Said {
    restarts.retain(|(volume, pid), attaches| {
        let gone = attaches.restarts.quiet(now)
            || attaches
                .process
                .as_ref()
                .is_some_and(|process| !alive(process));
        if gone {
            said_untold(volume, *pid, attaches.restarts.untold());
        }
        !gone
    });
    let attaches = restarts.entry((volume.clone(), pid)).or_default();
    if attaches.process.is_none() {
        attaches.process = process;
    }
    let said = attaches.restarts.seen(now, 1);
    attaches.quiet = !said.each();
    said
}

/// Says the attaches of `volume` by the vmm `pid` counted and not yet said.
fn said_untold(volume: &VolumeName, pid: Pid, untold: u64) {
    if untold > 0 {
        tracing::info!(%volume, %pid, untold, "the vmm attached the volume {untold} more times, not said one by one");
    }
}

/// Where this storage server's attachment numbers begin: the time in
/// nanoseconds since the epoch, so that they go on growing across a restart.
fn started_numbering() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |since| {
            u64::try_from(since.as_nanos()).unwrap_or(u64::MAX / 2)
        })
}

fn watch(
    inner: Arc<Inner>,
    volume: VolumeName,
    generation: u64,
    process: OwnedFd,
) -> tokio::task::AbortHandle {
    tokio::spawn(async move {
        // SAFETY: the pidfd is owned by the AsyncFd alone and is neither replaced nor closed while
        // it is registered.
        match unsafe { AsyncFd::register(process) } {
            Ok(process) => {
                if let Err(error) = process.readable().await {
                    tracing::warn!(%error, "cannot watch a vmm");
                    return;
                }
            }
            Err(error) => {
                tracing::warn!(%error, "cannot watch a vmm");
                return;
            }
        }
        if let Some(attachment) = inner.release(&volume, generation) {
            inner.untold(&volume, attachment.pid);
            tracing::info!(%volume, pid = %attachment.pid, "the vmm is gone; the volume is let go");
            let _ = tokio::task::spawn_blocking(move || attachment.end()).await;
            if let Some(disk) = inner.engine.disk(&volume) {
                disk.log_chunks();
            }
        }
    })
    .abort_handle()
}

struct Serving {
    inner: Arc<Inner>,
    volume: VolumeName,
    block: BlockName,
    pid: Pid,
    generation: u64,
    disk: Arc<Disk>,
    listener: UnixListener,
    path: PathBuf,
    ending: Arc<Ending>,
    /// Whether the session's lines are said at debug alone.
    quiet: bool,
}

impl Serving {
    fn run(self) {
        if let Some(stream) = self.accept() {
            quietly!(self.quiet, volume = %self.volume, pid = %self.pid, "the vmm connected");
            let id = vhost::id(self.block.as_str());
            match vhost::serve(
                stream,
                self.disk.clone(),
                id,
                self.inner.queues,
                vhost::Around {
                    channel: &self.ending.channel,
                    watcher: &self.inner.watcher,
                    volume: self.volume.as_str(),
                    mapped: &self.ending.mapped,
                },
            ) {
                Ok(()) => quietly!(self.quiet, volume = %self.volume, "the vmm disconnected"),
                Err(error) => {
                    tracing::warn!(volume = %self.volume, %error, "the vmm's connection ended")
                }
            }
        }
        #[cfg(feature = "testing")]
        let held = removal_held::reached(self.volume.as_str());
        // Its own socket only: a later session of the volume may have bound
        // another at the same path since this one was let go.
        {
            let mut sockets = locked(&self.inner.sockets);
            match sockets.get(&self.volume) {
                Some(bound) if *bound == self.generation => {
                    if let Err(error) = std::fs::remove_file(&self.path) {
                        tracing::warn!(path = %self.path.display(), %error, "cannot remove a volume's socket");
                    }
                    sockets.remove(&self.volume);
                }
                _ => {
                    tracing::info!(volume = %self.volume, "a later session of the volume has its socket now: it is left as it is");
                }
            }
        }
        #[cfg(feature = "testing")]
        if let Some(held) = held {
            removal_held::done(&held);
        }
        drop(self.inner.release(&self.volume, self.generation));
    }

    fn accept(&self) -> Option<UnixStream> {
        loop {
            let mut polled = [
                libc::pollfd {
                    fd: self.listener.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.ending.stop.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            // SAFETY: polled is an array of two pollfd that outlives the call.
            let polling = unsafe { libc::poll(polled.as_mut_ptr(), 2, -1) };
            if polling < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                tracing::error!(volume = %self.volume, "cannot wait for the vmm");
                return None;
            }
            if polled[1].revents != 0 {
                return None;
            }
            let stream = match self.listener.accept() {
                Ok((stream, _)) => stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(error) => {
                    tracing::warn!(volume = %self.volume, %error, "cannot accept a connection");
                    continue;
                }
            };
            let from =
                getsockopt(&stream, PeerCredentials).map(|credentials| Pid(credentials.pid()));
            match from {
                Ok(from) if from == self.pid => {}
                Ok(from) => {
                    tracing::warn!(volume = %self.volume, %from, attached = %self.pid, "a connection from another process is refused");
                    continue;
                }
                Err(error) => {
                    tracing::warn!(volume = %self.volume, %error, "a connection whose process cannot be told is refused");
                    continue;
                }
            }
            if let Err(error) = stream.set_nonblocking(false) {
                tracing::warn!(volume = %self.volume, %error, "cannot use a connection");
                continue;
            }
            let mut connection = locked(&self.ending.connection);
            if self.ending.stopped.load(Ordering::SeqCst) {
                return None;
            }
            match stream.try_clone() {
                Ok(clone) => *connection = Some(clone),
                Err(error) => {
                    tracing::warn!(volume = %self.volume, %error, "cannot use a connection");
                    continue;
                }
            }
            return Some(stream);
        }
    }
}

fn block_name(volume: &VolumeName, given: &str) -> BlockName {
    if given.is_empty() {
        tracing::warn!(%volume, "the vmm named no block; the volume's name is the serial number");
        BlockName::from(volume.as_str())
    } else {
        BlockName::from(given)
    }
}

#[tonic::async_trait]
impl crate::storage_server::Storage for Blocks {
    async fn serving(
        &self,
        _: Request<crate::ServingRequest>,
    ) -> Result<Response<crate::ServingAnswer>, Status> {
        let names = |volumes: Vec<VolumeName>| -> Vec<String> {
            volumes.into_iter().map(String::from).collect()
        };
        let poisoned = |poisoned: crate::engine::Poisoned| Status::internal(poisoned.to_string());
        let mut attached: Vec<VolumeName> = self
            .inner
            .attached
            .lock()
            .map_err(|_| poisoned(crate::engine::Poisoned("attached volumes")))?
            .keys()
            .cloned()
            .collect();
        attached.sort();
        // Off the runtime's threads: a slot whose open is under way is waited
        // for (Engine::warm_volumes).
        let engine = self.inner.engine.clone();
        let warm = tokio::task::spawn_blocking(move || engine.warm_volumes())
            .await
            .map_err(|error| Status::internal(format!("the warm volumes were not read: {error}")))?
            .map_err(poisoned)?;
        Ok(Response::new(crate::ServingAnswer {
            warm: names(warm),
            followed: names(self.inner.engine.followed_volumes().map_err(poisoned)?),
            attached: names(attached),
        }))
    }

    async fn attach(
        &self,
        request: Request<crate::AttachRequest>,
    ) -> Result<Response<crate::AttachAnswer>, Status> {
        let volume = VolumeName::from(request.get_ref().volume.clone());
        let block = block_name(&volume, &request.get_ref().r#as);
        let machine = Some(request.get_ref().machine.as_str())
            .filter(|machine| !machine.is_empty())
            .map(MachineId::from);
        let attached = async {
            let pid = peer(&request)?;
            Blocks::attach(self, pid, machine, volume.clone(), block).await
        }
        .await;
        let attachment = attached.map_err(|refused| refused.status(&volume))?;
        Ok(Response::new(crate::AttachAnswer {
            attached: volume.into(),
            attachment,
        }))
    }

    async fn detach(
        &self,
        request: Request<crate::DetachRequest>,
    ) -> Result<Response<crate::DetachAnswer>, Status> {
        let volume = VolumeName::from(request.get_ref().volume.clone());
        let named = request.get_ref().attachment;
        let detached = async {
            let pid = peer(&request)?;
            Blocks::detach(self, pid, volume.clone(), named).await
        }
        .await;
        let superseded = detached.map_err(|refused| refused.status(&volume))?;
        Ok(Response::new(crate::DetachAnswer {
            detached: volume.into(),
            superseded,
        }))
    }
}

/// For a test: an attach of a volume named here waits, once its warm has
/// ended and before it takes the attach lock, until the test lets it go on.
#[cfg(feature = "testing")]
pub mod paused {
    use std::sync::{Arc, Mutex, PoisonError};

    use tokio::sync::Notify;

    /// Notified when the attach has reached the pause; notify `go` to let
    /// it go on.
    #[derive(Default)]
    pub struct Pause {
        pub reached: Notify,
        pub go: Notify,
    }

    static PAUSES: Mutex<Vec<(String, Arc<Pause>)>> = Mutex::new(Vec::new());

    /// The next attach of `volume` pauses after its warm.
    pub fn after_warm(volume: &str) -> Arc<Pause> {
        let pause = Arc::new(Pause::default());
        PAUSES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((volume.to_owned(), Arc::clone(&pause)));
        pause
    }

    pub(super) async fn reached(volume: &str) {
        let pause = {
            let mut pauses = PAUSES.lock().unwrap_or_else(PoisonError::into_inner);
            let at = pauses.iter().position(|(paused, _)| paused == volume);
            at.map(|at| pauses.remove(at).1)
        };
        if let Some(pause) = pause {
            pause.reached.notify_one();
            pause.go.notified().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage_server::Storage as _;

    #[derive(Clone, Default)]
    struct Written(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Written {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            locked(&self.0).extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A vmm that attached a volume thirty times and is gone: a new vmm
    /// given its pid, within the same minute, has its first attach said as
    /// a first, and the gone one's count said as it goes.
    #[test]
    fn a_new_vmm_given_a_gone_vmms_pid_counts_its_attaches_afresh() {
        let written = Written::default();
        let _logs = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_max_level(tracing::Level::INFO)
                .with_writer({
                    let written = written.clone();
                    move || written.clone()
                })
                .finish(),
        );
        let mut gone = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let pid = Pid(i32::try_from(gone.id()).unwrap());
        let mut restarts = HashMap::new();
        let volume = VolumeName::from("v");
        let mut now = Instant::now();
        for _ in 0..30 {
            now += Duration::from_millis(30);
            attached_at(&mut restarts, &volume, pid, pidfd(pid).ok(), now);
        }
        now += Duration::from_millis(30);
        assert_eq!(
            attached_at(&mut restarts, &volume, pid, pidfd(pid).ok(), now),
            Said::Nothing,
            "the same vmm, still there, is counted"
        );
        gone.kill().unwrap();
        gone.wait().unwrap();
        now += Duration::from_millis(30);
        let new = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let mut new = new;
        let said = attached_at(
            &mut restarts,
            &volume,
            pid,
            pidfd(Pid(i32::try_from(new.id()).unwrap())).ok(),
            now,
        );
        new.kill().unwrap();
        new.wait().unwrap();
        assert_eq!(
            said,
            Said::Each { untold: 0 },
            "a new vmm under the gone one's pid is said as a first"
        );
        let lines = String::from_utf8(locked(&written.0).clone()).unwrap();
        assert!(
            lines.contains("the vmm attached the volume 21 more times, not said one by one"),
            "{lines}"
        );
    }

    /// Of a vmm that attached a volume thirty times within a minute, and
    /// then not again, what was counted and not said is said once the next
    /// attach of any vmm finds it a minute old, and what was kept of it goes:
    /// what is kept is only what attached within its minute.
    #[test]
    fn a_vmm_quiet_for_a_minute_has_its_untold_attaches_said_and_is_forgotten() {
        let written = Written::default();
        let _logs = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_max_level(tracing::Level::INFO)
                .with_writer({
                    let written = written.clone();
                    move || written.clone()
                })
                .finish(),
        );
        let mut restarts = HashMap::new();
        let (volume, other) = (VolumeName::from("v"), VolumeName::from("w"));
        let mut now = Instant::now();
        let each = usize::try_from(virtax_program::restarts::EACH).unwrap();
        let said: Vec<Said> = (0..30)
            .map(|_| {
                now += Duration::from_millis(30);
                attached_at(&mut restarts, &volume, Pid(7), None, now)
            })
            .collect();
        assert!(said[..each].iter().all(|said| said.each()));
        assert!(said[each..].iter().all(|said| *said == Said::Nothing));
        assert!(
            restarts[&(volume.clone(), Pid(7))].quiet,
            "the last was only counted"
        );
        attached_at(
            &mut restarts,
            &other,
            Pid(8),
            None,
            now + Duration::from_secs(30),
        );
        assert_eq!(restarts.len(), 2, "within its minute, it is kept");
        attached_at(
            &mut restarts,
            &other,
            Pid(8),
            None,
            now + Duration::from_secs(61),
        );
        assert_eq!(restarts.len(), 1, "a minute after its last, it goes");
        let lines = String::from_utf8(locked(&written.0).clone()).unwrap();
        assert!(
            lines.contains("the vmm attached the volume 20 more times, not said one by one"),
            "{lines}"
        );
    }

    /// The pidfd an attachment keeps answers for its own process: alive while
    /// it runs, and not once it has ended, whatever takes its pid after.
    #[test]
    fn a_kept_pidfd_says_whether_its_own_process_runs() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("a process");
        let pid = i32::try_from(child.id()).expect("a pid");
        let process = pidfd(Pid(pid)).expect("its pidfd");
        assert!(alive(&process), "it runs");
        child.kill().expect("ended");
        child.wait().expect("waited for");
        assert!(!alive(&process), "it has ended");
    }

    struct Plenty;

    impl vhost::Room for Plenty {
        fn free(&self) -> std::io::Result<vhost::Free> {
            Ok(vhost::Free {
                free: 1 << 40,
                total: 1 << 40,
            })
        }
    }

    fn poisoned<T: Send>(mutex: &Mutex<T>) {
        std::thread::scope(|scope| {
            let _ = scope
                .spawn(|| {
                    let _held = mutex.lock();
                    panic!("a panic while the lock is held");
                })
                .join();
        });
        assert!(mutex.is_poisoned());
    }

    /// A storage server whose engine or attachments a panic left half
    /// changed answers no list of what it serves, never an empty one: an
    /// empty answer is the one that lets a rollout go on.
    #[tokio::test]
    async fn a_storage_server_with_a_poisoned_lock_does_not_say_it_serves_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let link = crate::link::Link::new();
        let engine = crate::engine::Engine::new(crate::engine::EngineConfig {
            node: crate::engine::NodeName::from("worker-test"),
            local: directory.path().to_path_buf(),
            pools: std::collections::HashMap::new(),
            chunk: crate::engine::CHUNK,
            segment: crate::engine::SEGMENT,
            cluster: link.clone(),
            pieces: 4,
        })
        .unwrap();
        let blocks = Blocks::new(
            engine.clone(),
            link.clone(),
            vhost::Watcher::start(Arc::new(Plenty), vhost::BUDGET).unwrap(),
            directory.path().join("vhost"),
            1,
        );
        let answer = blocks
            .serving(Request::new(crate::ServingRequest {}))
            .await
            .expect("answered")
            .into_inner();
        assert!(answer.warm.is_empty() && answer.followed.is_empty() && answer.attached.is_empty());
        poisoned(&blocks.inner.attached);
        let refused = blocks
            .serving(Request::new(crate::ServingRequest {}))
            .await
            .unwrap_err();
        assert_eq!(refused.code(), tonic::Code::Internal, "{refused:?}");
        assert!(engine.warm_volumes().is_ok() && engine.followed_volumes().is_ok());
    }

    #[test]
    fn a_volume_given_up_after_a_move_is_said_at_info_and_one_dropped_under_a_vmm_warns() {
        assert_eq!(LetGo::GivenUp.said().0, tracing::Level::INFO);
        assert!(LetGo::GivenUp.said().1.contains("moved"));
        assert_eq!(LetGo::Dropped.said().0, tracing::Level::WARN);
    }

    #[test]
    fn the_serial_number_is_the_block_name_the_vmm_gives() {
        let volume = VolumeName::from("dsk_a91xz-live-0123456789");
        assert_eq!(
            &vhost::id(block_name(&volume, "boot").as_str())[..5],
            b"boot\0"
        );
        assert_eq!(
            vhost::id(block_name(&volume, "").as_str()),
            vhost::id(volume.as_str())
        );
    }

    #[test]
    fn a_caller_without_credentials_is_an_unknown_caller() {
        let refused = peer(&Request::new(())).unwrap_err();
        let status = refused.status(&VolumeName::from("any"));
        assert_eq!(status.code(), tonic::Code::PermissionDenied);
        let detail: Option<crate::UnknownCaller> =
            virtax_program::failure_detail(&status, "virtax.storage.UnknownCaller");
        assert_eq!(detail, Some(crate::UnknownCaller {}));
    }
}
