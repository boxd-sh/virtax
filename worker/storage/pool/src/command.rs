use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use bytes::{Bytes, BytesMut};

use crate::error::PoolError;
use crate::pdu::{Sgl, Sqe};

pub(crate) type ReadDone = Box<dyn FnOnce(Result<Vec<u8>, PoolError>) + Send>;
pub(crate) type Done = Box<dyn FnOnce(Result<(), PoolError>) + Send>;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) type Job = Box<dyn FnOnce() + Send>;

pub(crate) fn completions(threads: usize) -> io::Result<mpsc::Sender<Job>> {
    let (jobs, queue) = mpsc::channel::<Job>();
    let queue = Arc::new(Mutex::new(queue));
    for i in 0..threads {
        let queue = queue.clone();
        thread::Builder::new()
            .name(format!("virtax-pool-done{i}"))
            .spawn(move || {
                loop {
                    let next = lock(&queue).recv();
                    match next {
                        Ok(job) => job(),
                        Err(mpsc::RecvError) => return,
                    }
                }
            })?;
    }
    Ok(jobs)
}

pub(crate) enum Finish {
    Read(ReadDone),
    Done(Done),
}

struct OpState {
    left: usize,
    failed: Option<PoolError>,
    pieces: Vec<Option<BytesMut>>,
    finish: Option<Finish>,
}

pub(crate) struct Op {
    state: Mutex<OpState>,
}

impl Op {
    pub fn new(commands: usize, finish: Finish) -> Arc<Self> {
        let pieces = match finish {
            Finish::Read(_) => (0..commands).map(|_| None).collect(),
            Finish::Done(_) => Vec::new(),
        };
        Arc::new(Self {
            state: Mutex::new(OpState {
                left: commands,
                failed: None,
                pieces,
                finish: Some(finish),
            }),
        })
    }

    pub fn settle(&self, index: usize, outcome: Result<Option<BytesMut>, PoolError>) {
        let (finish, failed, pieces) = {
            let mut state = lock(&self.state);
            match outcome {
                Ok(Some(piece)) => {
                    if let Some(slot) = state.pieces.get_mut(index) {
                        *slot = Some(piece);
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    state.failed.get_or_insert(error);
                }
            }
            state.left -= 1;
            if state.left > 0 {
                return;
            }
            (
                state.finish.take(),
                state.failed.take(),
                std::mem::take(&mut state.pieces),
            )
        };
        match (finish, failed) {
            (Some(Finish::Read(done)), None) => done(Ok(assemble(pieces))),
            (Some(Finish::Read(done)), Some(error)) => done(Err(error)),
            (Some(Finish::Done(done)), None) => done(Ok(())),
            (Some(Finish::Done(done)), Some(error)) => done(Err(error)),
            (None, _) => {}
        }
    }
}

fn assemble(pieces: Vec<Option<BytesMut>>) -> Vec<u8> {
    let mut whole: Option<BytesMut> = None;
    for piece in pieces.into_iter().flatten() {
        match whole.as_mut() {
            Some(w) => w.unsplit(piece),
            None => whole = Some(piece),
        }
    }
    whole.map(Vec::from).unwrap_or_default()
}

pub(crate) struct Session {
    pub id: u64,
    pub controller: usize,
    pub cntlid: u16,
    pub path: SocketAddr,
    alive: AtomicBool,
    dirty: AtomicBool,
}

impl Session {
    pub fn new(id: u64, controller: usize, cntlid: u16, path: SocketAddr) -> Arc<Self> {
        Arc::new(Self {
            id,
            controller,
            cntlid,
            path,
            alive: AtomicBool::new(true),
            dirty: AtomicBool::new(false),
        })
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn end(&self) {
        self.alive.store(false, Ordering::SeqCst);
    }

    pub fn soil(&self) -> bool {
        !self.dirty.swap(true, Ordering::SeqCst)
    }

    pub fn clean(&self) {
        self.dirty.store(false, Ordering::SeqCst);
    }
}

pub(crate) enum Work {
    Read {
        lba: u64,
        blocks: u32,
        into: BytesMut,
    },
    Write {
        lba: u64,
        blocks: u32,
        data: Bytes,
        start: usize,
        len: usize,
    },
    Zeroes {
        lba: u64,
        blocks: u32,
    },
    Flush {
        session: Arc<Session>,
    },
}

impl Work {
    pub fn sqe(&self, nsid: u32, in_capsule: usize) -> Sqe {
        match self {
            Self::Read { lba, blocks, into } => {
                Sqe::read(nsid, *lba, *blocks).with_sgl(Sgl::Transport, into.len() as u32)
            }
            Self::Write {
                lba, blocks, len, ..
            } => {
                let sgl = match *len <= in_capsule {
                    true => Sgl::InCapsule,
                    false => Sgl::Transport,
                };
                Sqe::write(nsid, *lba, *blocks).with_sgl(sgl, *len as u32)
            }
            Self::Zeroes { lba, blocks } => {
                Sqe::write_zeroes(nsid, *lba, *blocks).with_sgl(Sgl::Transport, 0)
            }
            Self::Flush { .. } => Sqe::flush(nsid).with_sgl(Sgl::Transport, 0),
        }
    }

    pub fn inline(&self, in_capsule: usize) -> &[u8] {
        match self {
            Self::Write {
                data, start, len, ..
            } if *len <= in_capsule => &data[*start..*start + *len],
            _ => &[],
        }
    }

    pub const fn writes(&self) -> bool {
        matches!(self, Self::Write { .. } | Self::Zeroes { .. })
    }
}

pub(crate) struct Command {
    pub op: Arc<Op>,
    pub index: usize,
    pub work: Work,
    pub attempts: u32,
    pub class: crate::class::Class,
}

impl Command {
    pub fn into_piece(self) -> (Arc<Op>, usize, Option<BytesMut>) {
        match self.work {
            Work::Read { into, .. } => (self.op, self.index, Some(into)),
            _ => (self.op, self.index, None),
        }
    }
}
