use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, UNIX_EPOCH};

use bytes::Bytes;
use prost::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Code, Status, Streaming};
use virtax_cluster::ports;
use virtax_init_proto::files as wire_files;
use virtax_init_proto::init as wire;
use virtax_machine::MachineId;

use super::{
    AcceptFailed, Arrived, Connection, ConnectionId, Contents, Entry, EntryType, Exec, ExecFailed,
    Exited, FileFailed, FilePath, ListenFailed, Place, Signal, TunnelFailed, Typed, Unreachable,
    Written,
};
use crate::state::Learned;

mod proto {
    tonic::include_proto!("virtax.worker");
}

use proto::reach_client::ReachClient;
use proto::{CallRequest, CallStart, Chunk, call_request};

const SAID_WAITING: usize = 64;
const PIPE: usize = 64 * 1024;

#[derive(Debug, Clone, Copy)]
enum Method {
    Exec,
    Tunnel,
    Listen,
    Accept,
    Read,
    Write,
    Stat,
    List,
    Mkdir,
    Remove,
    Rename,
    Realpath,
}

impl Method {
    fn path(self) -> &'static str {
        match self {
            Self::Exec => "/virtax.init.Init/Exec",
            Self::Tunnel => "/virtax.init.Init/Tunnel",
            Self::Listen => "/virtax.init.Init/Listen",
            Self::Accept => "/virtax.init.Init/Accept",
            Self::Read => "/virtax.files.Files/Read",
            Self::Write => "/virtax.files.Files/Write",
            Self::Stat => "/virtax.files.Files/Stat",
            Self::List => "/virtax.files.Files/List",
            Self::Mkdir => "/virtax.files.Files/Mkdir",
            Self::Remove => "/virtax.files.Files/Remove",
            Self::Rename => "/virtax.files.Files/Rename",
            Self::Realpath => "/virtax.files.Files/Realpath",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Reach {
    learned: Learned,
    machine: MachineId,
}

fn unreachable(status: &Status) -> Unreachable {
    Unreachable(status.message().to_owned())
}

impl Reach {
    pub fn new(learned: Learned, machine: MachineId) -> Self {
        Self { learned, machine }
    }

    fn worker(&self) -> Result<String, Unreachable> {
        let view = self.learned.borrow();
        let machine = view
            .machine(&self.machine)
            .ok_or_else(|| Unreachable(format!("no machine {}", self.machine)))?;
        let on = machine
            .on
            .as_ref()
            .ok_or_else(|| Unreachable(format!("the machine {} is on no worker", self.machine)))?;
        let worker = view
            .worker(on)
            .ok_or_else(|| Unreachable(format!("no worker {on}")))?;
        Ok(match worker.at.as_str().parse::<IpAddr>() {
            Ok(address) => format!("http://{}", SocketAddr::new(address, ports::WORKERS)),
            Err(_) => format!("http://{}:{}", worker.at, ports::WORKERS),
        })
    }

    async fn call(
        &self,
        method: Method,
        said: mpsc::Receiver<Bytes>,
    ) -> Result<Streaming<Chunk>, Status> {
        let at = self
            .worker()
            .map_err(|Unreachable(reason)| Status::unavailable(reason))?;
        let mut client = ReachClient::connect(at)
            .await
            .map_err(|error| Status::unavailable(error.to_string()))?;
        let start = CallRequest {
            request: Some(call_request::Request::Start(CallStart {
                machine: self.machine.to_string(),
                method: method.path().to_owned(),
            })),
        };
        let chunks = ReceiverStream::new(said).map(|bytes| CallRequest {
            request: Some(call_request::Request::Chunk(Chunk {
                bytes: bytes.to_vec(),
            })),
        });
        let requests = tokio_stream::once(start).chain(chunks);
        Ok(client.call(requests).await?.into_inner())
    }

    async fn once<A: Message + Default>(
        &self,
        method: Method,
        request: impl Message,
    ) -> Result<A, Status> {
        let (send, said) = mpsc::channel(1);
        let _ = send.send(Bytes::from(request.encode_to_vec())).await;
        drop(send);
        let mut answers = self.call(method, said).await?;
        let chunk = answers
            .message()
            .await?
            .ok_or_else(|| Status::unavailable("init said nothing"))?;
        A::decode(chunk.bytes.as_slice()).map_err(|error| Status::unavailable(error.to_string()))
    }

    pub async fn exec(
        &self,
        exec: Exec,
        mut typed: mpsc::Receiver<Typed>,
    ) -> Result<mpsc::Receiver<Written>, ExecFailed> {
        let (send, said) = mpsc::channel(SAID_WAITING);
        let user = exec.user.clone();
        let first = wire::ExecRequest {
            command: exec.command,
            cwd: exec.cwd,
            env: exec.env.into_iter().collect(),
            user: exec.user,
            terminal: exec.terminal.map(|size| wire::Terminal {
                columns: size.columns,
                rows: size.rows,
            }),
            timeout: exec.timeout.map(|timeout| timeout.as_secs_f64()),
            typed: None,
        };
        let _ = send.send(Bytes::from(first.encode_to_vec())).await;
        tokio::spawn(async move {
            while let Some(said) = typed.recv().await {
                let typed = match said {
                    Typed::Chunk(bytes) => wire::typed::Typed::Chunk(wire::Chunk {
                        bytes: bytes.to_vec(),
                    }),
                    Typed::Resize(size) => wire::typed::Typed::Resize(wire::Resize {
                        columns: size.columns,
                        rows: size.rows,
                    }),
                    Typed::Signal(signal) => wire::typed::Typed::Signal(match signal {
                        Signal::Int => wire::Signal::Int,
                        Signal::Term => wire::Signal::Term,
                        Signal::Kill => wire::Signal::Kill,
                        Signal::Hup => wire::Signal::Hup,
                    }
                        as i32),
                    Typed::End => wire::typed::Typed::End(true),
                };
                let request = wire::ExecRequest {
                    typed: Some(wire::Typed { typed: Some(typed) }),
                    ..wire::ExecRequest::default()
                };
                if send
                    .send(Bytes::from(request.encode_to_vec()))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        });
        let mut answers =
            self.call(Method::Exec, said)
                .await
                .map_err(|status| match status.code() {
                    Code::InvalidArgument => ExecFailed::NoSuchUser(user.unwrap_or_default()),
                    _ => ExecFailed::Unreachable(unreachable(&status)),
                })?;
        let (written, out) = mpsc::channel(SAID_WAITING);
        tokio::spawn(async move {
            loop {
                let chunk = match answers.message().await {
                    Ok(Some(chunk)) => chunk,
                    Ok(None) | Err(_) => {
                        let _ = written.send(Written::Exited(Exited::Code(-1))).await;
                        return;
                    }
                };
                let Ok(said) = wire::Written::decode(chunk.bytes.as_slice()) else {
                    continue;
                };
                let said = match said.written {
                    Some(wire::written::Written::Output(bytes)) => Written::Output(bytes.into()),
                    Some(wire::written::Written::Errors(bytes)) => Written::Errors(bytes.into()),
                    Some(wire::written::Written::Exited(exited)) => {
                        Written::Exited(match exited.exited {
                            Some(wire::exited::Exited::Code(code)) => Exited::Code(code),
                            Some(wire::exited::Exited::Signal(signal)) => Exited::Signal(signal),
                            None => Exited::Code(-1),
                        })
                    }
                    None => continue,
                };
                let ended = matches!(said, Written::Exited(_));
                if written.send(said).await.is_err() || ended {
                    return;
                }
            }
        });
        Ok(out)
    }

    async fn piped<M: Message + 'static>(
        &self,
        method: Method,
        first: M,
        then: fn(Vec<u8>) -> M,
    ) -> Result<Connection, Status> {
        let (send, said) = mpsc::channel(SAID_WAITING);
        let _ = send.send(Bytes::from(first.encode_to_vec())).await;
        let mut answers = self.call(method, said).await?;
        let (ours, theirs) = tokio::io::duplex(PIPE);
        let (mut reading, mut writing) = tokio::io::split(ours);
        tokio::spawn(async move {
            let mut buffer = vec![0; PIPE];
            loop {
                match reading.read(&mut buffer).await {
                    Ok(0) | Err(_) => return,
                    Ok(read) => {
                        let sent = then(buffer.get(..read).unwrap_or_default().to_vec());
                        if send.send(Bytes::from(sent.encode_to_vec())).await.is_err() {
                            return;
                        }
                    }
                }
            }
        });
        tokio::spawn(async move {
            while let Ok(Some(chunk)) = answers.message().await {
                let Ok(said) = wire::Chunk::decode(chunk.bytes.as_slice()) else {
                    return;
                };
                if writing.write_all(&said.bytes).await.is_err() {
                    return;
                }
            }
            let _ = writing.shutdown().await;
        });
        Ok(Box::new(theirs))
    }

    pub async fn tunnel(&self, to: Place) -> Result<Connection, TunnelFailed> {
        let first = wire::TunnelRequest {
            to: Some(place(to)),
            sent: None,
        };
        self.piped(Method::Tunnel, first, |bytes| wire::TunnelRequest {
            to: None,
            sent: Some(wire::Chunk { bytes }),
        })
        .await
        .map_err(|status| match status.code() {
            Code::NotFound => TunnelFailed::NothingListens,
            _ => TunnelFailed::Unreachable(unreachable(&status)),
        })
    }

    pub async fn listen(&self, at: Place) -> Result<mpsc::Receiver<Arrived>, ListenFailed> {
        let (send, said) = mpsc::channel(1);
        let request = wire::ListenRequest {
            at: Some(place(at)),
        };
        let _ = send.send(Bytes::from(request.encode_to_vec())).await;
        let mut answers =
            self.call(Method::Listen, said)
                .await
                .map_err(|status| match status.code() {
                    Code::FailedPrecondition => ListenFailed::InUse,
                    _ => ListenFailed::Unreachable(unreachable(&status)),
                })?;
        let (arrived, out) = mpsc::channel(SAID_WAITING);
        tokio::spawn(async move {
            let _open = send;
            loop {
                let answer = tokio::select! {
                    () = arrived.closed() => return,
                    answer = answers.message() => answer,
                };
                let Ok(Some(chunk)) = answer else {
                    return;
                };
                let Ok(said) = wire::ListenAnswer::decode(chunk.bytes.as_slice()) else {
                    continue;
                };
                let said = Arrived {
                    connection: ConnectionId(said.connection),
                    from: said.from,
                };
                if arrived.send(said).await.is_err() {
                    return;
                }
            }
        });
        Ok(out)
    }

    pub async fn accept(&self, connection: ConnectionId) -> Result<Connection, AcceptFailed> {
        let first = wire::AcceptRequest {
            connection: connection.0.clone(),
            sent: None,
        };
        let id = connection.0.clone();
        self.piped(Method::Accept, first, |bytes| wire::AcceptRequest {
            connection: String::new(),
            sent: Some(wire::Chunk { bytes }),
        })
        .await
        .map_err(|status| match status.code() {
            Code::NotFound => AcceptFailed::NoSuchConnection(ConnectionId(id)),
            _ => AcceptFailed::Unreachable(unreachable(&status)),
        })
    }

    pub async fn read(
        &self,
        path: FilePath,
        offset: Option<u64>,
        length: Option<u64>,
    ) -> Result<Contents, FileFailed> {
        let (send, said) = mpsc::channel(1);
        let request = wire_files::ReadRequest {
            path: path.clone(),
            offset,
            length,
        };
        let _ = send.send(Bytes::from(request.encode_to_vec())).await;
        drop(send);
        let failed = |status: Status| file_failure(&path, &status);
        let mut answers = self.call(Method::Read, said).await.map_err(failed)?;
        let mut entry = None;
        let mut bytes = Vec::new();
        while let Some(chunk) = answers.message().await.map_err(failed)? {
            let said = wire_files::Read::decode(chunk.bytes.as_slice())
                .map_err(|error| FileFailed::Unreachable(error.to_string()))?;
            match said.read {
                Some(wire_files::read::Read::Entry(said)) => entry = Some(said),
                Some(wire_files::read::Read::Chunk(chunk)) => bytes.extend_from_slice(&chunk.bytes),
                Some(wire_files::read::Read::End(end)) => {
                    let arrived = bytes.len() as u64;
                    if end.sent != arrived {
                        return Err(FileFailed::SizeMismatch {
                            said: end.sent,
                            arrived,
                        });
                    }
                    let entry = entry
                        .ok_or_else(|| FileFailed::Unreachable("init sent no entry".to_owned()))?;
                    return Ok(Contents {
                        entry: from_wire(entry),
                        bytes: bytes.into(),
                    });
                }
                None => {}
            }
        }
        Err(FileFailed::Unreachable("the read was cut short".to_owned()))
    }

    pub async fn write(
        &self,
        path: FilePath,
        mode: Option<u32>,
        size: Option<u64>,
        mut bytes: mpsc::Receiver<Bytes>,
    ) -> Result<Entry, FileFailed> {
        let (send, said) = mpsc::channel(SAID_WAITING);
        let first = wire_files::WriteRequest {
            path: path.clone(),
            mode,
            size,
            bytes: None,
        };
        let _ = send.send(Bytes::from(first.encode_to_vec())).await;
        tokio::spawn(async move {
            while let Some(chunk) = bytes.recv().await {
                let request = wire_files::WriteRequest {
                    bytes: Some(wire_files::Chunk {
                        bytes: chunk.to_vec(),
                    }),
                    ..wire_files::WriteRequest::default()
                };
                if send
                    .send(Bytes::from(request.encode_to_vec()))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        });
        let failed = |status: Status| file_failure(&path, &status);
        let mut answers = self.call(Method::Write, said).await.map_err(failed)?;
        let chunk = answers
            .message()
            .await
            .map_err(failed)?
            .ok_or_else(|| FileFailed::Unreachable("init said nothing".to_owned()))?;
        wire_files::Entry::decode(chunk.bytes.as_slice())
            .map(from_wire)
            .map_err(|error| FileFailed::Unreachable(error.to_string()))
    }

    pub async fn stat(&self, path: FilePath) -> Result<Entry, FileFailed> {
        let request = wire_files::StatRequest { path: path.clone() };
        self.once::<wire_files::Entry>(Method::Stat, request)
            .await
            .map(from_wire)
            .map_err(|status| file_failure(&path, &status))
    }

    pub async fn list(&self, path: FilePath) -> Result<Vec<Entry>, FileFailed> {
        let (send, said) = mpsc::channel(1);
        let request = wire_files::ListRequest { path: path.clone() };
        let _ = send.send(Bytes::from(request.encode_to_vec())).await;
        drop(send);
        let failed = |status: Status| file_failure(&path, &status);
        let mut answers = self.call(Method::List, said).await.map_err(failed)?;
        let mut entries = Vec::new();
        while let Some(chunk) = answers.message().await.map_err(failed)? {
            let entry = wire_files::Entry::decode(chunk.bytes.as_slice())
                .map_err(|error| FileFailed::Unreachable(error.to_string()))?;
            entries.push(from_wire(entry));
        }
        Ok(entries)
    }

    pub async fn mkdir(&self, path: FilePath, mode: Option<u32>) -> Result<Entry, FileFailed> {
        let request = wire_files::MkdirRequest {
            path: path.clone(),
            mode,
        };
        self.once::<wire_files::Entry>(Method::Mkdir, request)
            .await
            .map(from_wire)
            .map_err(|status| file_failure(&path, &status))
    }

    pub async fn remove(&self, path: FilePath, recursive: bool) -> Result<FilePath, FileFailed> {
        let request = wire_files::RemoveRequest {
            path: path.clone(),
            recursive: Some(recursive),
        };
        self.once::<wire_files::RemoveAnswer>(Method::Remove, request)
            .await
            .map(|answer| answer.removed)
            .map_err(|status| file_failure(&path, &status))
    }

    pub async fn rename(
        &self,
        from: FilePath,
        to: FilePath,
        overwrite: bool,
    ) -> Result<Entry, FileFailed> {
        let request = wire_files::RenameRequest {
            from: from.clone(),
            to,
            overwrite: Some(overwrite),
        };
        self.once::<wire_files::Entry>(Method::Rename, request)
            .await
            .map(from_wire)
            .map_err(|status| file_failure(&from, &status))
    }

    pub async fn realpath(&self, path: FilePath) -> Result<FilePath, FileFailed> {
        let request = wire_files::RealpathRequest { path: path.clone() };
        self.once::<wire_files::RealpathAnswer>(Method::Realpath, request)
            .await
            .map(|answer| answer.path)
            .map_err(|status| file_failure(&path, &status))
    }
}

fn place(place: Place) -> wire::Place {
    wire::Place {
        at: Some(match place {
            Place::Port { port, address } => wire::place::At::Port(wire::Port {
                port: u32::from(port),
                address,
            }),
            Place::Socket(path) => wire::place::At::Socket(path),
        }),
    }
}

fn kind(kind: i32) -> EntryType {
    match wire_files::EntryType::try_from(kind) {
        Ok(wire_files::EntryType::File) => EntryType::File,
        Ok(wire_files::EntryType::Directory) => EntryType::Directory,
        Ok(wire_files::EntryType::Symlink) => EntryType::Symlink,
        Ok(wire_files::EntryType::Other) | Err(_) => EntryType::Other,
    }
}

fn from_wire(entry: wire_files::Entry) -> Entry {
    let modified = entry.modified.map_or(UNIX_EPOCH, |at| {
        UNIX_EPOCH
            + Duration::from_secs(u64::try_from(at.seconds).unwrap_or(0))
            + Duration::from_nanos(u64::try_from(at.nanos).unwrap_or(0))
    });
    Entry {
        name: entry.name,
        path: entry.path,
        kind: kind(entry.r#type),
        target: entry.target.map(kind),
        size: entry.size,
        mode: entry.mode,
        modified,
        uid: entry.uid,
        gid: entry.gid,
        symlink: entry.symlink,
    }
}

fn file_failure(path: &[u8], status: &Status) -> FileFailed {
    let path = path.to_vec();
    match (status.code(), status.message()) {
        (Code::NotFound, _) => FileFailed::NotFound(path),
        (Code::PermissionDenied, _) => FileFailed::Denied(path),
        (Code::ResourceExhausted, _) => FileFailed::NoSpace(path),
        (Code::FailedPrecondition, "this is a directory") => FileFailed::IsDirectory(path),
        (Code::FailedPrecondition, "a part of the path is not a directory") => {
            FileFailed::NotDirectory(path)
        }
        (Code::FailedPrecondition, "the directory is not empty") => FileFailed::NotEmpty(path),
        (Code::FailedPrecondition, "only a regular file can be read or written this way") => {
            FileFailed::NotRegular(path)
        }
        (Code::FailedPrecondition, "the path is in use, as a mount point is") => {
            FileFailed::Busy(path)
        }
        (Code::FailedPrecondition, "the two paths are on different file systems") => {
            FileFailed::CrossDevice(path)
        }
        (Code::FailedPrecondition, "the file system cannot be written") => {
            FileFailed::ReadOnly(path)
        }
        (Code::FailedPrecondition, _) => FileFailed::Exists(path),
        (Code::InvalidArgument, "symlinks on the path lead in a circle") => FileFailed::Loop(path),
        (Code::InvalidArgument, "a name on the path is too long") => FileFailed::TooLong(path),
        (Code::InvalidArgument, _) => FileFailed::BadPath,
        (Code::Unavailable, "the disk under the file system failed") => FileFailed::IoError(path),
        (_, message) => FileFailed::Unreachable(message.to_owned()),
    }
}
