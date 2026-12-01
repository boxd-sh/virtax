mod fake;
mod reach;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use virtax_machine::MachineId;

use crate::state::Learned;

pub use fake::Fake;
pub use reach::Reach;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub columns: u32,
    pub rows: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Exec {
    pub command: Vec<String>,
    pub cwd: Option<String>,
    pub env: BTreeMap<String, String>,
    pub user: Option<String>,
    pub terminal: Option<Size>,
    pub timeout: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Int,
    Term,
    Kill,
    Hup,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Typed {
    Chunk(Bytes),
    Resize(Size),
    Signal(Signal),
    End,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exited {
    Code(i32),
    Signal(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Written {
    Output(Bytes),
    Errors(Bytes),
    Exited(Exited),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Port { port: u16, address: Option<String> },
    Socket(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConnectionId(pub String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrived {
    pub connection: ConnectionId,
    pub from: Option<String>,
}

pub trait Pipe: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Pipe for T {}

pub type Connection = Box<dyn Pipe>;

#[derive(Debug, Clone, thiserror::Error)]
#[error("init cannot be reached: {0}")]
pub struct Unreachable(pub String);

#[derive(Debug, Clone, thiserror::Error)]
pub enum ExecFailed {
    #[error("the machine has no such user: {0}")]
    NoSuchUser(String),
    #[error(transparent)]
    Unreachable(#[from] Unreachable),
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum TunnelFailed {
    #[error("nothing listens there inside the machine")]
    NothingListens,
    #[error(transparent)]
    Unreachable(#[from] Unreachable),
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum ListenFailed {
    #[error("something inside the machine listens there already")]
    InUse,
    #[error(transparent)]
    Unreachable(#[from] Unreachable),
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum AcceptFailed {
    #[error("no such connection waits to be taken: {}", .0.0)]
    NoSuchConnection(ConnectionId),
    #[error(transparent)]
    Unreachable(#[from] Unreachable),
}

pub type FilePath = Vec<u8>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryType {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: Vec<u8>,
    pub path: FilePath,
    pub kind: EntryType,
    pub target: Option<EntryType>,
    pub size: u64,
    pub mode: u32,
    pub modified: SystemTime,
    pub uid: u32,
    pub gid: u32,
    pub symlink: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FileFailed {
    #[error("nothing is at this path")]
    NotFound(FilePath),
    #[error("the machine's user may not do this here")]
    Denied(FilePath),
    #[error("something is at this path already")]
    Exists(FilePath),
    #[error("this is a directory")]
    IsDirectory(FilePath),
    #[error("a part of the path is not a directory")]
    NotDirectory(FilePath),
    #[error("the directory is not empty")]
    NotEmpty(FilePath),
    #[error("only a regular file can be read or written this way")]
    NotRegular(FilePath),
    #[error("the path is in use, as a mount point is")]
    Busy(FilePath),
    #[error("the two paths are on different file systems")]
    CrossDevice(FilePath),
    #[error("the file system cannot be written")]
    ReadOnly(FilePath),
    #[error("symlinks on the path lead in a circle")]
    Loop(FilePath),
    #[error("a name on the path is too long")]
    TooLong(FilePath),
    #[error("this is not a path: it is empty or has a zero byte in it")]
    BadPath,
    #[error("fewer or more bytes arrived than the write said it would send")]
    SizeMismatch { said: u64, arrived: u64 },
    #[error("the file system is full")]
    NoSpace(FilePath),
    #[error("the disk under the file system failed")]
    IoError(FilePath),
    #[error("init cannot be reached: {0}")]
    Unreachable(String),
}

impl From<Unreachable> for FileFailed {
    fn from(Unreachable(reason): Unreachable) -> Self {
        Self::Unreachable(reason)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contents {
    pub entry: Entry,
    pub bytes: Bytes,
}

#[derive(Debug, Clone)]
pub enum Backend {
    Fake(Arc<Fake>),
    Reach(Learned),
}

impl Backend {
    pub fn fake(root: PathBuf) -> Self {
        Self::Fake(Arc::new(Fake::new(root)))
    }

    pub fn init(&self, machine: &MachineId) -> Init {
        match self {
            Self::Fake(fake) => Init::Fake(Arc::clone(fake), machine.clone()),
            Self::Reach(learned) => Init::Reach(Reach::new(learned.clone(), machine.clone())),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Init {
    Fake(Arc<Fake>, MachineId),
    Reach(Reach),
}

impl Init {
    pub async fn exec(
        &self,
        exec: Exec,
        typed: mpsc::Receiver<Typed>,
    ) -> Result<mpsc::Receiver<Written>, ExecFailed> {
        match self {
            Self::Fake(fake, _) => fake.exec(exec, typed).await,
            Self::Reach(reach) => reach.exec(exec, typed).await,
        }
    }

    pub async fn tunnel(&self, to: Place) -> Result<Connection, TunnelFailed> {
        match self {
            Self::Fake(fake, _) => fake.tunnel(to).await,
            Self::Reach(reach) => reach.tunnel(to).await,
        }
    }

    pub async fn listen(&self, at: Place) -> Result<mpsc::Receiver<Arrived>, ListenFailed> {
        match self {
            Self::Fake(fake, _) => fake.listen(at).await,
            Self::Reach(reach) => reach.listen(at).await,
        }
    }

    pub async fn accept(&self, connection: ConnectionId) -> Result<Connection, AcceptFailed> {
        match self {
            Self::Fake(fake, _) => fake.accept(connection).await,
            Self::Reach(reach) => reach.accept(connection).await,
        }
    }

    pub async fn read(
        &self,
        path: FilePath,
        offset: Option<u64>,
        length: Option<u64>,
    ) -> Result<Contents, FileFailed> {
        match self {
            Self::Fake(fake, _) => fake.read(path, offset, length).await,
            Self::Reach(reach) => reach.read(path, offset, length).await,
        }
    }

    pub async fn write(
        &self,
        path: FilePath,
        mode: Option<u32>,
        size: Option<u64>,
        bytes: mpsc::Receiver<Bytes>,
    ) -> Result<Entry, FileFailed> {
        match self {
            Self::Fake(fake, _) => fake.write(path, mode, size, bytes).await,
            Self::Reach(reach) => reach.write(path, mode, size, bytes).await,
        }
    }

    pub async fn stat(&self, path: FilePath) -> Result<Entry, FileFailed> {
        match self {
            Self::Fake(fake, _) => fake.stat(path).await,
            Self::Reach(reach) => reach.stat(path).await,
        }
    }

    pub async fn list(&self, path: FilePath) -> Result<Vec<Entry>, FileFailed> {
        match self {
            Self::Fake(fake, _) => fake.list(path).await,
            Self::Reach(reach) => reach.list(path).await,
        }
    }

    pub async fn mkdir(&self, path: FilePath, mode: Option<u32>) -> Result<Entry, FileFailed> {
        match self {
            Self::Fake(fake, _) => fake.mkdir(path, mode).await,
            Self::Reach(reach) => reach.mkdir(path, mode).await,
        }
    }

    pub async fn remove(&self, path: FilePath, recursive: bool) -> Result<FilePath, FileFailed> {
        match self {
            Self::Fake(fake, _) => fake.remove(path, recursive).await,
            Self::Reach(reach) => reach.remove(path, recursive).await,
        }
    }

    pub async fn rename(
        &self,
        from: FilePath,
        to: FilePath,
        overwrite: bool,
    ) -> Result<Entry, FileFailed> {
        match self {
            Self::Fake(fake, _) => fake.rename(from, to, overwrite).await,
            Self::Reach(reach) => reach.rename(from, to, overwrite).await,
        }
    }

    pub async fn realpath(&self, path: FilePath) -> Result<FilePath, FileFailed> {
        match self {
            Self::Fake(fake, _) => fake.realpath(path).await,
            Self::Reach(reach) => reach.realpath(path).await,
        }
    }
}
