use std::collections::HashMap;
use std::ffi::CString;
use std::ffi::OsStr;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nix::errno::Errno;
use nix::fcntl::OFlag;
use nix::sys::stat::Mode;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::codegen::BoxStream;
use tonic::{Code, Status, Streaming};
use virtax_init_proto::init::{
    AcceptRequest, Chunk, InUse, ListenAnswer, ListenRequest, NoSuchConnection, NoUserSaid,
    NotAllowed, NothingListens, Place, Port, TunnelRequest, place,
};

use crate::machine::Machine;

const CHUNK: usize = 64 * 1024;
const PATIENCE: Duration = Duration::from_secs(10);
const MOST_SOCKET_NAME: usize = 107;
const WAIT: Duration = Duration::from_secs(30);
const SOCKET_MODE: u32 = 0o600;
/// The lowest port a user other than root listens on, whatever the machine's
/// kernel allows, as OpenSSH's server holds it.
const LOWEST_PORT_OF_ANY_USER: u16 = 1024;

pub enum Spot {
    Port(SocketAddr),
    Socket(Vec<u8>),
}

impl Spot {
    pub fn parse(place: Option<Place>) -> Result<Self, Status> {
        match place.and_then(|place| place.at) {
            Some(place::At::Port(Port { port, address })) => {
                let port = u16::try_from(port)
                    .ok()
                    .filter(|port| *port != 0)
                    .ok_or_else(|| {
                        Status::invalid_argument("a port is a number from 1 to 65535")
                    })?;
                let address = match address {
                    Some(address) => address.parse::<IpAddr>().map_err(|_| {
                        Status::invalid_argument(format!("{address} is not an IP address"))
                    })?,
                    None => IpAddr::V4(Ipv4Addr::LOCALHOST),
                };
                Ok(Self::Port(SocketAddr::new(address, port)))
            }
            Some(place::At::Socket(path)) if !path.is_empty() && !path.contains('\0') => {
                Ok(Self::Socket(path.into_bytes()))
            }
            Some(place::At::Socket(_)) => Err(Status::invalid_argument("a socket needs a path")),
            None => Err(Status::invalid_argument("say where: a port or a socket")),
        }
    }
}

pub fn nothing_listens() -> Status {
    virtax_guest_program::failure(
        Code::NotFound,
        "nothing listens there inside the machine",
        "virtax.init.NothingListens",
        &NothingListens {},
    )
}

fn unreachable(error: &io::Error) -> Status {
    match Errno::from_raw(error.raw_os_error().unwrap_or(0)) {
        Errno::ECONNREFUSED | Errno::ENOENT | Errno::ENOTDIR | Errno::ECONNRESET => {
            nothing_listens()
        }
        Errno::ENAMETOOLONG => too_long(),
        _ => Status::unavailable(format!("cannot connect there: {error}")),
    }
}

fn too_long() -> Status {
    Status::invalid_argument("the socket's name is longer than a socket can be named")
}

pub struct Socket {
    pub directory: OwnedFd,
    pub name: Vec<u8>,
}

impl Socket {
    fn within<T: Send>(&self, work: impl FnOnce(&Path) -> io::Result<T> + Send) -> io::Result<T> {
        if self.name.len() > MOST_SOCKET_NAME {
            return Err(io::Error::from_raw_os_error(libc::ENAMETOOLONG));
        }
        let name = Path::new(OsStr::from_bytes(&self.name));
        let directory = self.directory.as_raw_fd();
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    // SAFETY: unshare and fchdir take plain numbers; only this thread's working directory changes.
                    let moved = unsafe {
                        libc::unshare(libc::CLONE_FS) == 0 && libc::fchdir(directory) == 0
                    };
                    if !moved {
                        return Err(io::Error::last_os_error());
                    }
                    work(name)
                })
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("the socket's thread failed")))
        })
    }

    fn connect(&self) -> io::Result<UnixStream> {
        let stream = self.within(|name| std::os::unix::net::UnixStream::connect(name))?;
        stream.set_nonblocking(true)?;
        UnixStream::from_std(stream)
    }

    /// Binds the socket with its mode, and gives it to `owner` through a
    /// descriptor of it: nothing here is done to the socket by a name that
    /// could have been swapped for a link meanwhile.
    fn bind(&self, owner: (u32, u32)) -> io::Result<UnixListener> {
        let listener = self.within(|name| {
            nix::sys::stat::umask(Mode::from_bits_truncate(0o777 & !SOCKET_MODE));
            let listener = std::os::unix::net::UnixListener::bind(name)?;
            given_to(name, owner)?;
            Ok(listener)
        })?;
        listener.set_nonblocking(true)?;
        UnixListener::from_std(listener)
    }
}

/// Gives what is at `name` to `uid` and `gid` when it is the socket this
/// program just bound there, through a descriptor opened without following a
/// link: a socket of this program's own with no other name. A link put in its
/// place is neither followed nor given away, and neither is anything else, a
/// hard link to another socket among them.
fn given_to(name: &Path, (uid, gid): (u32, u32)) -> io::Result<()> {
    let socket = nix::fcntl::open(
        name,
        OFlag::O_PATH | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?;
    let seen = nix::sys::stat::fstat(&socket)?;
    let just_bound = seen.st_mode & libc::S_IFMT == libc::S_IFSOCK
        && seen.st_uid == nix::unistd::geteuid().as_raw()
        && seen.st_nlink == 1;
    if !just_bound {
        return Err(io::Error::from_raw_os_error(libc::EEXIST));
    }
    // SAFETY: the descriptor is this function's own and the name is an empty C
    // string; AT_EMPTY_PATH makes fchownat act on the descriptor itself.
    let done = unsafe {
        libc::fchownat(
            socket.as_raw_fd(),
            c"".as_ptr(),
            uid,
            gid,
            libc::AT_EMPTY_PATH,
        )
    };
    if done != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The machine's root as init sees it: a user cannot open another process's
/// root, so init opens it before any work done as a user.
fn world_root(world: Option<i32>) -> io::Result<OwnedFd> {
    let root = world.map_or_else(
        || PathBuf::from("/"),
        |pid| PathBuf::from(format!("/proc/{pid}/root")),
    );
    nix::fcntl::open(
        Path::new(&root),
        OFlag::O_PATH | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)
}

/// The directory a socket at `path` is in, as a path from the root, and the
/// socket's own name; none for a path with no name.
fn split(path: &[u8]) -> io::Result<Option<(CString, Vec<u8>)>> {
    let parts: Vec<&[u8]> = path
        .split(|byte| *byte == b'/')
        .filter(|part| !part.is_empty())
        .collect();
    let Some((name, parents)) = parts.split_last() else {
        return Ok(None);
    };
    let mut parent = b"/".to_vec();
    for part in parents {
        parent.extend_from_slice(part);
        parent.push(b'/');
    }
    let parent = CString::new(parent).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    Ok(Some((parent, name.to_vec())))
}

pub fn locate(world: Option<i32>, path: &[u8]) -> io::Result<Option<Socket>> {
    let root = world_root(world)?;
    let Some((parent, name)) = split(path)? else {
        return Ok(None);
    };
    let directory =
        crate::files::in_root(&root, parent.as_c_str(), OFlag::O_PATH | OFlag::O_DIRECTORY)?;
    Ok(Some(Socket { directory, name }))
}

/// Does `work` in a thread of its own that has taken on `user`'s groups, gid
/// and uid, with a working directory, umask and root of its own: what `work`
/// reaches, makes or connects to, it does with that user's rights, and the
/// kernel names that user as the peer of what it connects to. Given the
/// machine's root (`within`), the thread's root is that one, in the mounts
/// the machine's command and its sessions see: a path, a link's target among
/// them, is taken as they take it and never leads out of it. The thread ends
/// with the work, so nothing else of init ever runs as the user.
fn as_user<T: Send>(
    user: &crate::spawn::Identity,
    within: Option<&OwnedFd>,
    work: impl FnOnce() -> io::Result<T> + Send,
) -> io::Result<T> {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                // SAFETY: unshare takes a flag; afterwards this thread's working directory, root
                // and umask are its own.
                if unsafe { libc::unshare(libc::CLONE_FS) } != 0 {
                    return Err(io::Error::last_os_error());
                }
                if let Some(root) = within {
                    rooted(root)?;
                }
                taken_on(user)?;
                work()
            })
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("the user's thread failed")))
    })
}

/// Makes `root` this thread's root. A program that is not root cannot, and
/// keeps its own, as it keeps its groups.
fn rooted(root: &OwnedFd) -> io::Result<()> {
    nix::unistd::fchdir(root)?;
    // SAFETY: chroot to the working directory just entered, for this thread alone, which has
    // unshared its filesystem attributes.
    if unsafe { libc::chroot(c".".as_ptr()) } != 0 && nix::unistd::geteuid().is_root() {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Takes `user` on for this thread alone.
fn taken_on(user: &crate::spawn::Identity) -> io::Result<()> {
    // SAFETY: raw system calls with plain numbers, and a pointer and length that describe
    // `groups`, which outlives the call; unlike glibc's wrappers they change this thread's
    // credentials only. A program that is not root keeps its own groups, as spawn does.
    unsafe {
        if libc::syscall(libc::SYS_setgroups, user.groups.len(), user.groups.as_ptr()) != 0
            && libc::getuid() == 0
        {
            return Err(io::Error::last_os_error());
        }
        if libc::syscall(libc::SYS_setresgid, user.gid, user.gid, user.gid) != 0
            || libc::syscall(libc::SYS_setresuid, user.uid, user.uid, user.uid) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Enters, as the user this thread has taken on, the directory a socket at
/// `path` is in, from `root`: every directory on the way is passed with that
/// user's rights. That directory and the socket's own name.
fn entered(root: &OwnedFd, path: &[u8]) -> io::Result<(OwnedFd, Vec<u8>)> {
    let (parent, name) = split(path)?.ok_or_else(|| io::Error::from_raw_os_error(libc::ENOENT))?;
    if name.len() > MOST_SOCKET_NAME {
        return Err(io::Error::from_raw_os_error(libc::ENAMETOOLONG));
    }
    let directory =
        crate::files::in_root(root, parent.as_c_str(), OFlag::O_PATH | OFlag::O_DIRECTORY)?;
    nix::unistd::fchdir(&directory)?;
    Ok((directory, name))
}

fn refused_to_the_user(error: &io::Error) -> bool {
    matches!(
        Errno::from_raw(error.raw_os_error().unwrap_or(0)),
        Errno::EACCES | Errno::EPERM
    )
}

/// A connection made as `user`: a socket the user may not reach answers as if
/// nothing listened there.
async fn connect_as(
    world: Option<i32>,
    user: crate::spawn::Identity,
    spot: Spot,
) -> Result<Connection, Status> {
    enum Made {
        Tcp(std::net::TcpStream),
        Unix(std::os::unix::net::UnixStream),
    }
    let root = match &spot {
        Spot::Socket(_) => Some(world_root(world).map_err(|error| unreachable(&error))?),
        Spot::Port(_) => None,
    };
    let made = tokio::task::spawn_blocking(move || {
        as_user(&user, root.as_ref(), || match (spot, root.as_ref()) {
            (Spot::Port(address), _) => {
                std::net::TcpStream::connect_timeout(&address, PATIENCE).map(Made::Tcp)
            }
            (Spot::Socket(path), Some(root)) => {
                let (_, name) = entered(root, &path)?;
                std::os::unix::net::UnixStream::connect(Path::new(OsStr::from_bytes(&name)))
                    .map(Made::Unix)
            }
            (Spot::Socket(_), None) => Err(io::Error::from_raw_os_error(libc::ENOENT)),
        })
    })
    .await
    .map_err(|error| Status::internal(error.to_string()))?;
    let made = match made {
        Ok(made) => made,
        Err(error) if refused_to_the_user(&error) => return Err(nothing_listens()),
        Err(error) => return Err(unreachable(&error)),
    };
    let connection = match made {
        Made::Tcp(stream) => stream
            .set_nonblocking(true)
            .and_then(|()| TcpStream::from_std(stream))
            .map(Connection::Tcp),
        Made::Unix(stream) => stream
            .set_nonblocking(true)
            .and_then(|()| UnixStream::from_std(stream))
            .map(Connection::Unix),
    };
    connection.map_err(|error| unreachable(&error))
}

/// A socket that names neither the user it is for nor the user it is
/// listened on as, or names both: init never makes a socket as root at a
/// path a caller gave, and never removes one by its name as root.
fn no_user_said() -> Status {
    virtax_guest_program::failure(
        Code::InvalidArgument,
        "a socket is listened on for a user or as a user, one of the two",
        "virtax.init.NoUserSaid",
        &NoUserSaid {},
    )
}

fn not_allowed(user: String) -> Status {
    virtax_guest_program::failure(
        Code::PermissionDenied,
        "the user may not listen there",
        "virtax.init.NotAllowed",
        &NotAllowed { user },
    )
}

/// A listener made as `user`, only where that user may: a socket is made with
/// the user's own rights at its path and is the user's (0600), and a port or
/// a path the user may not take is refused.
async fn bind_as(
    world: Option<i32>,
    user: crate::spawn::Identity,
    named: String,
    spot: Spot,
) -> Result<Listener, Status> {
    enum Bound {
        Tcp(std::net::TcpListener),
        Unix(std::os::unix::net::UnixListener, OwnedFd, Vec<u8>),
    }
    if let Spot::Port(address) = &spot
        && address.port() < LOWEST_PORT_OF_ANY_USER
        && user.uid != 0
    {
        return Err(not_allowed(named));
    }
    let root = match &spot {
        Spot::Socket(_) => Some(world_root(world).map_err(|error| unbindable(&error))?),
        Spot::Port(_) => None,
    };
    let theirs = copied(&user);
    let bound = tokio::task::spawn_blocking(move || {
        as_user(&user, root.as_ref(), || match (spot, root.as_ref()) {
            (Spot::Port(address), _) => std::net::TcpListener::bind(address).map(Bound::Tcp),
            (Spot::Socket(path), Some(root)) => {
                let (directory, name) = entered(root, &path)?;
                nix::sys::stat::umask(Mode::from_bits_truncate(0o777 & !SOCKET_MODE));
                std::os::unix::net::UnixListener::bind(Path::new(OsStr::from_bytes(&name)))
                    .map(|listener| Bound::Unix(listener, directory, name))
            }
            (Spot::Socket(_), None) => Err(io::Error::from_raw_os_error(libc::ENOENT)),
        })
    })
    .await
    .map_err(|error| Status::internal(error.to_string()))?;
    let bound = match bound {
        Ok(bound) => bound,
        Err(error) if refused_to_the_user(&error) => return Err(not_allowed(named)),
        Err(error) => return Err(unbindable(&error)),
    };
    match bound {
        Bound::Tcp(listener) => listener
            .set_nonblocking(true)
            .and_then(|()| TcpListener::from_std(listener))
            .map(Listener::Tcp)
            .map_err(|error| unbindable(&error)),
        Bound::Unix(listener, directory, name) => {
            let socket = Socket { directory, name };
            listener
                .set_nonblocking(true)
                .and_then(|()| UnixListener::from_std(listener))
                .map(|listener| Listener::Unix {
                    listener,
                    socket,
                    made: None,
                    theirs,
                })
                .map_err(|error| unbindable(&error))
        }
    }
}

pub async fn connect(world: Option<i32>, spot: Spot) -> Result<Connection, Status> {
    match spot {
        Spot::Port(address) => {
            match tokio::time::timeout(PATIENCE, TcpStream::connect(address)).await {
                Ok(Ok(stream)) => Ok(Connection::Tcp(stream)),
                Ok(Err(error)) => Err(unreachable(&error)),
                Err(_) => Err(Status::unavailable(format!(
                    "no answer from {address} within {} seconds",
                    PATIENCE.as_secs()
                ))),
            }
        }
        Spot::Socket(path) => {
            let stream = tokio::task::spawn_blocking(move || {
                locate(world, &path)?
                    .map(|socket| socket.connect())
                    .transpose()
            })
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(|error| unreachable(&error))?
            .ok_or_else(nothing_listens)?;
            Ok(Connection::Unix(stream))
        }
    }
}

pub enum Connection {
    Tcp(TcpStream),
    Unix(UnixStream),
}

/// Whether a tunnel's caller ends each direction by itself (it said halves),
/// or takes the end of what the far end sends for the tunnel's end, as
/// before halves were said.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Halves {
    Each,
    Whole,
}

impl Halves {
    pub fn asked(halves: Option<bool>) -> Self {
        match halves {
            Some(true) => Self::Each,
            Some(false) | None => Self::Whole,
        }
    }
}

pub fn carry<R: Send + 'static>(
    connection: Connection,
    halves: Halves,
    first: Option<Chunk>,
    requests: Streaming<R>,
    sent: fn(R) -> Option<Chunk>,
) -> BoxStream<Chunk> {
    match (connection, halves) {
        (Connection::Tcp(stream), Halves::Whole) => whole(stream, first, requests, sent),
        (Connection::Unix(stream), Halves::Whole) => whole(stream, first, requests, sent),
        (Connection::Tcp(stream), Halves::Each) => {
            let reset = Reset::of_tcp(&stream);
            in_halves(stream, reset, first, requests, sent)
        }
        (Connection::Unix(stream), Halves::Each) => {
            in_halves(stream, Reset::Unix, first, requests, sent)
        }
    }
}

/// How a connection whose caller's side was cut is ended, so that the peer
/// in the machine sees a failure and never a clean end: a TCP connection is
/// reset (closed with SO_LINGER at 0); a unix socket has no reset, and is
/// closed.
enum Reset {
    Tcp(Option<OwnedFd>),
    Unix,
}

impl Reset {
    fn of_tcp(stream: &TcpStream) -> Self {
        use std::os::fd::AsFd;
        Self::Tcp(stream.as_fd().try_clone_to_owned().ok())
    }

    /// Makes the connection's close a reset: it is sent once every handle of
    /// it is dropped.
    fn now(self) {
        if let Self::Tcp(Some(socket)) = self {
            let reset = nix::libc::linger {
                l_onoff: 1,
                l_linger: 0,
            };
            if let Err(errno) =
                nix::sys::socket::setsockopt(&socket, nix::sys::socket::sockopt::Linger, &reset)
            {
                tracing::debug!(%errno, "a tunnel's connection cannot be reset; it is closed");
            }
        }
    }
}

/// How what the caller sends ended.
enum Sent {
    /// The caller ended it: the service is told so (its reading side ends).
    Ended,
    /// The service stopped reading: a write to it failed.
    Stopped,
    /// The caller's stream failed or was cut: not an end.
    Cut(Status),
}

/// Carries a connection both ways for a caller that said halves, each
/// direction until it is closed itself, as on a TCP connection: the end of
/// what the service sends ends that direction alone and is said to the caller
/// (a chunk that says ended), and what the caller still sends reaches the
/// service until the caller ends it (its own ended, or the end of what it
/// sends) or the service stops reading; the answers end, whole, once both
/// directions have. A caller's side cut short resets the connection and fails
/// the answers.
fn in_halves<C, R>(
    connection: C,
    reset: Reset,
    first: Option<Chunk>,
    mut requests: Streaming<R>,
    sent: fn(R) -> Option<Chunk>,
) -> BoxStream<Chunk>
where
    C: AsyncRead + AsyncWrite + Send + 'static,
    R: Send + 'static,
{
    let (mut reading, mut writing) = tokio::io::split(connection);
    let mut writer = tokio::spawn(async move {
        if let Some(chunk) = first
            && writing.write_all(&chunk.bytes).await.is_err()
        {
            return Sent::Stopped;
        }
        loop {
            match requests.message().await {
                Ok(Some(request)) => match sent(request) {
                    // The caller's side was cut short: the service is reset,
                    // never told an end (a unix socket is closed: it has no
                    // reset).
                    Some(chunk) if chunk.cut => {
                        return Sent::Cut(Status::cancelled("what the caller sends was cut short"));
                    }
                    // The last bytes the caller sends may come with its end:
                    // they are written before the service is told the end.
                    Some(chunk) if chunk.ended => {
                        if writing.write_all(&chunk.bytes).await.is_err() {
                            return Sent::Stopped;
                        }
                        let _ = writing.shutdown().await;
                        return Sent::Ended;
                    }
                    Some(chunk) if writing.write_all(&chunk.bytes).await.is_err() => {
                        return Sent::Stopped;
                    }
                    Some(_) | None => {}
                },
                Ok(None) => {
                    let _ = writing.shutdown().await;
                    return Sent::Ended;
                }
                Err(status) => return Sent::Cut(status),
            }
        }
    });
    let (send, receive) = mpsc::channel(16);
    tokio::spawn(async move {
        let mut buffer = vec![0; CHUNK];
        let mut theirs_ended = false;
        let mut ours: Option<Sent> = None;
        loop {
            tokio::select! {
                read = reading.read(&mut buffer), if !theirs_ended => match read {
                    Ok(0) => {
                        // The service ended what it sends: that direction
                        // alone, said to the caller. The answers stay open
                        // until what the caller sends ends too.
                        theirs_ended = true;
                        let ended = Chunk {
                            bytes: Vec::new(),
                            ended: true,
                            cut: false,
                        };
                        if send.send(Ok(ended)).await.is_err() {
                            writer.abort();
                            reset.now();
                            return;
                        }
                        if ours.is_some() {
                            return;
                        }
                    }
                    Ok(read) => {
                        let chunk = Chunk {
                            bytes: buffer[..read].to_vec(),
                            ended: false,
                            cut: false,
                        };
                        if send.send(Ok(chunk)).await.is_err() {
                            writer.abort();
                            reset.now();
                            return;
                        }
                    }
                    Err(error) => {
                        writer.abort();
                        let _ = send
                            .send(Err(Status::unavailable(format!(
                                "the connection broke: {error}"
                            ))))
                            .await;
                        return;
                    }
                },
                done = &mut writer, if ours.is_none() => match done.unwrap_or(Sent::Stopped) {
                    Sent::Cut(status) => {
                        reset.now();
                        let _ = send.send(Err(status)).await;
                        return;
                    }
                    other => {
                        if theirs_ended {
                            return;
                        }
                        ours = Some(other);
                    }
                },
                () = send.closed() => {
                    writer.abort();
                    reset.now();
                    return;
                }
            }
        }
    });
    Box::pin(ReceiverStream::new(receive))
}

/// Carries a connection both ways for a caller that did not say halves, as
/// tunnels always did: the end of what the service sends ends the tunnel, and
/// what the caller sends after it is not carried.
fn whole<C, R>(
    connection: C,
    first: Option<Chunk>,
    mut requests: Streaming<R>,
    sent: fn(R) -> Option<Chunk>,
) -> BoxStream<Chunk>
where
    C: AsyncRead + AsyncWrite + Send + 'static,
    R: Send + 'static,
{
    let (mut reading, mut writing) = tokio::io::split(connection);
    let writer = tokio::spawn(async move {
        if let Some(chunk) = first
            && writing.write_all(&chunk.bytes).await.is_err()
        {
            return;
        }
        loop {
            match requests.message().await {
                Ok(Some(request)) => {
                    if let Some(chunk) = sent(request)
                        && writing.write_all(&chunk.bytes).await.is_err()
                    {
                        return;
                    }
                }
                Ok(None) => {
                    let _ = writing.shutdown().await;
                    std::future::pending::<()>().await;
                }
                Err(_) => return,
            }
        }
    });
    let (send, receive) = mpsc::channel(16);
    tokio::spawn(async move {
        let mut buffer = vec![0; CHUNK];
        loop {
            let read = tokio::select! {
                read = reading.read(&mut buffer) => read,
                () = send.closed() => break,
            };
            match read {
                Ok(0) => break,
                Ok(read) => {
                    let chunk = Chunk {
                        bytes: buffer[..read].to_vec(),
                        ended: false,
                        cut: false,
                    };
                    if send.send(Ok(chunk)).await.is_err() {
                        break;
                    }
                }
                Err(error) => {
                    let _ = send
                        .send(Err(Status::unavailable(format!(
                            "the connection broke: {error}"
                        ))))
                        .await;
                    break;
                }
            }
        }
        writer.abort();
    });
    Box::pin(ReceiverStream::new(receive))
}

pub async fn tunnel(
    machine: &Machine,
    mut requests: Streaming<TunnelRequest>,
) -> Result<BoxStream<Chunk>, Status> {
    let first = requests
        .message()
        .await?
        .ok_or_else(|| Status::invalid_argument("a tunnel needs its request"))?;
    let spot = Spot::parse(first.to)?;
    let connection = match first.r#as {
        None => connect(machine.pid(), spot).await?,
        Some(user) => {
            let user = crate::users::find(Path::new("/"), Some(&user))
                .map_err(crate::exec::no_such_user)?;
            connect_as(machine.pid(), user.identity, spot).await?
        }
    };
    Ok(carry(
        connection,
        Halves::asked(first.halves),
        first.sent,
        requests,
        |request| request.sent,
    ))
}

pub struct Waiting {
    next: AtomicU64,
    connections: Mutex<HashMap<String, Connection>>,
}

impl Waiting {
    pub fn new() -> Arc<Self> {
        let start = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        Arc::new(Self {
            next: AtomicU64::new(start << 20),
            connections: Mutex::new(HashMap::new()),
        })
    }

    fn connections(&self) -> std::sync::MutexGuard<'_, HashMap<String, Connection>> {
        self.connections
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn keep(self: &Arc<Self>, connection: Connection) -> String {
        let id = format!("{:x}", self.next.fetch_add(1, Ordering::Relaxed));
        self.connections().insert(id.clone(), connection);
        let waiting = Arc::clone(self);
        let forgotten = id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(WAIT).await;
            waiting.connections().remove(&forgotten);
        });
        id
    }

    fn take(&self, id: &str) -> Option<Connection> {
        self.connections().remove(id)
    }
}

fn in_use() -> Status {
    virtax_guest_program::failure(
        Code::FailedPrecondition,
        "something inside the machine listens there already",
        "virtax.init.InUse",
        &InUse {},
    )
}

fn unbindable(error: &io::Error) -> Status {
    match Errno::from_raw(error.raw_os_error().unwrap_or(0)) {
        Errno::EADDRINUSE | Errno::EEXIST => in_use(),
        Errno::ENAMETOOLONG => too_long(),
        Errno::EADDRNOTAVAIL => {
            Status::invalid_argument(format!("the machine has no such address: {error}"))
        }
        Errno::ENOENT | Errno::ENOTDIR => Status::invalid_argument(format!(
            "the socket's directory does not exist inside the machine: {error}"
        )),
        _ => Status::internal(format!("cannot listen there: {error}")),
    }
}

enum Listener {
    Tcp(TcpListener),
    Unix {
        listener: UnixListener,
        socket: Socket,
        /// The directory made for the socket, in the directory that holds it.
        made: Option<Socket>,
        /// The user whose the socket (and the directory made for it) is: they
        /// are removed with that user's own rights, so that a name the user
        /// has put something else at is never removed for them by root. Every
        /// socket init listens on is a user's.
        theirs: crate::spawn::Identity,
    },
}

impl Listener {
    async fn accept(&self) -> io::Result<(Connection, Option<String>)> {
        match self {
            Self::Tcp(listener) => listener
                .accept()
                .await
                .map(|(stream, from)| (Connection::Tcp(stream), Some(from.to_string()))),
            Self::Unix { listener, .. } => listener
                .accept()
                .await
                .map(|(stream, _)| (Connection::Unix(stream), None)),
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Self::Unix {
            socket,
            made,
            theirs,
            ..
        } = self
        {
            let remove = || {
                let _ = nix::unistd::unlinkat(
                    &socket.directory,
                    socket.name.as_slice(),
                    nix::unistd::UnlinkatFlags::NoRemoveDir,
                );
                if let Some(made) = made.as_ref() {
                    let _ = nix::unistd::unlinkat(
                        &made.directory,
                        made.name.as_slice(),
                        nix::unistd::UnlinkatFlags::RemoveDir,
                    );
                }
                Ok(())
            };
            let _ = as_user(theirs, None, remove);
        }
    }
}

fn copied(user: &crate::spawn::Identity) -> crate::spawn::Identity {
    crate::spawn::Identity {
        uid: user.uid,
        gid: user.gid,
        groups: user.groups.clone(),
    }
}

/// A port listened on by init itself.
async fn bind_port(address: SocketAddr) -> Result<Listener, Status> {
    TcpListener::bind(address)
        .await
        .map(Listener::Tcp)
        .map_err(|error| unbindable(&error))
}

/// A socket at `path` that is `owner`'s alone: the directory that holds it is
/// made anew, is the owner's and lets nobody else in, and is refused when
/// anything is at its path already; the socket in it is the owner's too.
async fn bind_alone(
    world: Option<i32>,
    user: crate::spawn::Identity,
    path: Vec<u8>,
) -> Result<Listener, Status> {
    let owner = (user.uid, user.gid);
    let Some((directory, name)) = path
        .iter()
        .rposition(|byte| *byte == b'/')
        .map(|at| (path[..at].to_vec(), path[at + 1..].to_vec()))
        .filter(|(directory, name)| !directory.is_empty() && !name.is_empty())
    else {
        return Err(Status::invalid_argument(
            "a socket for a user is named inside a directory made for it",
        ));
    };
    tokio::task::spawn_blocking(move || {
        let made =
            locate(world, &directory)?.ok_or_else(|| io::Error::from_raw_os_error(libc::ENOENT))?;
        let own = made_closed(&made)?;
        let socket = Socket {
            directory: own,
            name,
        };
        let given = socket.bind(owner).and_then(|listener| {
            handed_over(&socket.directory, owner)?;
            Ok(listener)
        });
        match given {
            Ok(listener) => Ok(Listener::Unix {
                listener,
                socket,
                made: Some(made),
                theirs: user,
            }),
            Err(error) => {
                let _ = nix::unistd::unlinkat(
                    &socket.directory,
                    socket.name.as_slice(),
                    nix::unistd::UnlinkatFlags::NoRemoveDir,
                );
                let _ = nix::unistd::unlinkat(
                    &made.directory,
                    made.name.as_slice(),
                    nix::unistd::UnlinkatFlags::RemoveDir,
                );
                Err(error)
            }
        }
    })
    .await
    .map_err(|error| Status::internal(error.to_string()))?
    .map_err(|error| unbindable(&error))
}

/// Makes the directory `made` names, failing when anything is there already,
/// and opens it without following a link. What is opened must be this
/// program's own, empty and closed to everyone else, the directory just made:
/// a directory someone else put there meanwhile is refused and left as it is.
/// It stays this program's alone until [`handed_over`].
fn made_closed(made: &Socket) -> io::Result<OwnedFd> {
    let name = made.name.as_slice();
    nix::sys::stat::mkdirat(&made.directory, name, Mode::S_IRWXU)?;
    let directory = nix::fcntl::openat(
        &made.directory,
        name,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?;
    let seen = nix::sys::stat::fstat(&directory)?;
    let ours = seen.st_mode & libc::S_IFMT == libc::S_IFDIR
        && seen.st_uid == nix::unistd::geteuid().as_raw()
        && seen.st_nlink == 2
        && seen.st_mode & 0o077 == 0;
    if !ours {
        return Err(io::Error::from_raw_os_error(libc::EEXIST));
    }
    Ok(directory)
}

/// Gives the directory to `owner` alone, by its descriptor, once everything in
/// it is as it will stay.
fn handed_over(directory: &OwnedFd, (uid, gid): (u32, u32)) -> io::Result<()> {
    nix::sys::stat::fchmod(directory, Mode::S_IRWXU)?;
    nix::unistd::fchown(
        directory,
        Some(nix::unistd::Uid::from_raw(uid)),
        Some(nix::unistd::Gid::from_raw(gid)),
    )?;
    Ok(())
}

pub async fn listen(
    machine: &Machine,
    request: ListenRequest,
) -> Result<BoxStream<ListenAnswer>, Status> {
    let spot = Spot::parse(request.at)?;
    let listener = match (request.r#for, request.r#as, spot) {
        (Some(_), Some(_), _) | (None, None, Spot::Socket(_)) => return Err(no_user_said()),
        (None, Some(named), spot) => {
            let user = crate::users::find(Path::new("/"), Some(&named))
                .map_err(crate::exec::no_such_user)?;
            bind_as(machine.pid(), user.identity, named, spot).await?
        }
        (None, None, Spot::Port(address)) => bind_port(address).await?,
        (Some(user), None, Spot::Socket(path)) => {
            let user = crate::users::find(Path::new("/"), Some(&user))
                .map_err(crate::exec::no_such_user)?;
            bind_alone(machine.pid(), user.identity, path).await?
        }
        (Some(_), None, Spot::Port(_)) => {
            return Err(Status::invalid_argument("only a socket is for a user"));
        }
    };
    let waiting = machine.waiting();
    let (send, receive) = mpsc::channel(16);
    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                accepted = listener.accept() => accepted,
                () = send.closed() => break,
            };
            match accepted {
                Ok((connection, from)) => {
                    let connection = waiting.keep(connection);
                    if send
                        .send(Ok(ListenAnswer { connection, from }))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(error) => tracing::warn!(%error, "cannot take a connection"),
            }
        }
        drop(listener);
    });
    Ok(Box::pin(ReceiverStream::new(receive)))
}

pub async fn accept(
    machine: &Machine,
    mut requests: Streaming<AcceptRequest>,
) -> Result<BoxStream<Chunk>, Status> {
    let first = requests
        .message()
        .await?
        .ok_or_else(|| Status::invalid_argument("an accept needs its request"))?;
    let connection = machine.waiting().take(&first.connection).ok_or_else(|| {
        virtax_guest_program::failure(
            Code::NotFound,
            "no such connection waits to be taken",
            "virtax.init.NoSuchConnection",
            &NoSuchConnection {
                connection: first.connection.clone(),
            },
        )
    })?;
    Ok(carry(
        connection,
        Halves::asked(first.halves),
        first.sent,
        requests,
        |request| request.sent,
    ))
}

#[cfg(test)]
mod given {
    use std::os::unix::fs::MetadataExt;

    use super::given_to;

    #[test]
    fn only_the_socket_just_bound_under_its_one_name_is_given_away() {
        let tmp = tempfile::tempdir().expect("a directory");
        let me = std::fs::metadata("/proc/self").expect("this process");
        let owner = (me.uid(), me.gid());
        let bound = tmp.path().join("bound.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&bound).expect("a socket");
        given_to(&bound, owner).expect("the socket just bound is given");
        let linked = tmp.path().join("linked.sock");
        std::fs::hard_link(&bound, &linked).expect("a second name for the same socket");
        given_to(&linked, owner).expect_err("a socket with another name is someone else's");
        let file = tmp.path().join("file");
        std::fs::write(&file, b"").expect("a file");
        given_to(&file, owner).expect_err("only a socket is given");
    }
}
