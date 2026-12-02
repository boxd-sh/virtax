mod class;
mod command;
mod controller;
mod error;
mod link;
mod pdu;
mod volume;
mod wire;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod on_pool;
#[cfg(test)]
mod tests;

use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use bytes::{Bytes, BytesMut};

use crate::command::{Finish, Op, Work};
use crate::controller::Controller;
use crate::volume::{KATO, Limits, Namespace, QUEUES, Shared, Zeroes};

pub use crate::class::{BACKGROUND_EVERY, Class, Queues, class, in_background};
pub use crate::error::{ConfigError, Fault, PoolError, Step};
pub use crate::pdu::{ControllerIdentity, NamespaceIdentity, PduKind, Protocol, Status};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub paths: Vec<SocketAddr>,
    pub subsystem: String,
    pub host_nqn: String,
    pub host_id: [u8; 16],
}

/// `connections` controllers are kept, the n-th on path n, each with two I/O queues of 32 commands.
/// `timeout` bounds every command; a command is tried five times before it fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub target: Target,
    pub nguid: [u8; 16],
    pub connections: usize,
    pub timeout: Duration,
}

/// One namespace of an NVMe over TCP target. Clones share the connections, which close with the last clone.
#[derive(Clone)]
pub struct PoolVolume {
    handle: Arc<Handle>,
}

struct Handle {
    shared: Arc<Shared>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.shared.close();
    }
}

impl fmt::Debug for PoolVolume {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let shared = &self.handle.shared;
        f.debug_struct("PoolVolume")
            .field("nsid", &shared.namespace.nsid)
            .field("size", &shared.size())
            .field("block", &(1u32 << shared.namespace.shift))
            .finish_non_exhaustive()
    }
}

fn validate(config: &Config) -> Result<(), ConfigError> {
    let t = &config.target;
    if t.paths.is_empty() {
        return Err(ConfigError::NoPaths);
    }
    if config.connections == 0 {
        return Err(ConfigError::NoConnections);
    }
    if config.timeout.is_zero() {
        return Err(ConfigError::NoTimeout);
    }
    for nqn in [&t.subsystem, &t.host_nqn] {
        if nqn.len() > pdu::NQN_MAX {
            return Err(ConfigError::LongNqn(nqn.len()));
        }
    }
    Ok(())
}

fn wait<T: Send + 'static>(
    start: impl FnOnce(Box<dyn FnOnce(Result<T, PoolError>) + Send>),
) -> Result<T, PoolError> {
    let (tx, rx) = mpsc::sync_channel(1);
    start(Box::new(move |r| {
        let _ = tx.send(r);
    }));
    rx.recv().unwrap_or(Err(PoolError::Closed))
}

type Tried = Result<(Controller, Option<NamespaceIdentity>), Fault>;

struct Piece {
    lba: u64,
    blocks: u32,
    offset: usize,
    len: usize,
}

impl PoolVolume {
    /// # Errors
    /// `Config` for a config that cannot work, `NoNamespace` when the subsystem lacks the NGUID,
    /// `Unreachable` when no controller could be set up. Controllers that fail here are retried in the background.
    pub fn connect(config: &Config) -> Result<Self, PoolError> {
        validate(config)?;
        let target = &config.target;
        let tries: Vec<(SocketAddr, Tried)> = thread::scope(|s| {
            let running: Vec<_> = (0..config.connections)
                .map(|i| {
                    let path = target.paths[i % target.paths.len()];
                    let handle = s.spawn(move || {
                        let mut c =
                            Controller::connect(target, path, KATO, config.timeout, QUEUES)?;
                        let found = c.find(&config.nguid)?;
                        Ok((c, found))
                    });
                    (path, handle)
                })
                .collect();
            running
                .into_iter()
                .map(|(path, h)| {
                    (
                        path,
                        h.join().unwrap_or_else(|p| std::panic::resume_unwind(p)),
                    )
                })
                .collect()
        });
        let mut first: Option<Namespace> = None;
        let mut last: Option<(SocketAddr, Fault)> = None;
        let mut missing = false;
        let controllers: Vec<Result<Controller, Fault>> = tries
            .into_iter()
            .map(|(path, tried)| {
                let outcome = match tried {
                    Ok((c, Some(found))) => match &first {
                        None => {
                            first = Some(Namespace {
                                nsid: found.nsid,
                                nguid: found.nguid,
                                shift: found.block_shift,
                                size: found.bytes(),
                            });
                            Ok(c)
                        }
                        Some(want) => volume::check_namespace(want, &found).map(|()| c),
                    },
                    Ok((_, None)) => {
                        missing = true;
                        Err(Fault::NoNamespace)
                    }
                    Err(fault) => Err(fault),
                };
                if let Err(fault) = &outcome {
                    tracing::warn!(%path, %fault, "pool controller did not come up");
                    last = Some((path, fault.clone()));
                }
                outcome
            })
            .collect();
        let Some(namespace) = first else {
            return Err(match (missing, last) {
                (true, _) => PoolError::NoNamespace(config.nguid),
                (false, Some((path, fault))) => PoolError::Unreachable { path, fault },
                (false, None) => PoolError::Unreachable {
                    path: target.paths[0],
                    fault: Fault::Closed,
                },
            });
        };
        let limits = Limits::of(
            &controllers.iter().flatten().collect::<Vec<_>>(),
            namespace.shift,
        );
        let shared = Shared::new(
            target.clone(),
            config.timeout,
            namespace,
            limits,
            config.connections,
        )
        .map_err(|e| PoolError::Unreachable {
            path: target.paths[0],
            fault: Fault::from(e),
        })?;
        volume::start(&shared, controllers)?;
        tracing::info!(
            nsid = namespace.nsid,
            size = namespace.size,
            block = 1u32 << namespace.shift,
            connections = shared.lanes_up(),
            largest = limits.transfer,
            "pool volume connected"
        );
        Ok(Self {
            handle: Arc::new(Handle { shared }),
        })
    }

    #[cfg(test)]
    fn kill_connection(&self, lane: usize) -> bool {
        self.shared().kill_lane(lane)
    }

    #[cfg(test)]
    fn connections_up(&self) -> usize {
        self.shared().lanes_up()
    }

    #[cfg(test)]
    fn largest_command(&self) -> u64 {
        self.shared().limits.transfer
    }

    fn shared(&self) -> &Arc<Shared> {
        &self.handle.shared
    }

    pub fn size(&self) -> u64 {
        self.shared().size()
    }

    /// Asks the target for the volume's size again, as when it was made larger
    /// while in use: the size only grows; a smaller answer is logged, never
    /// taken.
    ///
    /// # Errors
    /// `Unavailable` when no controller answers within the timeout, `Lost` when
    /// the one asked could not tell.
    pub fn refresh(&self) -> Result<u64, PoolError> {
        self.shared().refresh()
    }

    pub fn block(&self) -> u32 {
        1 << self.shared().namespace.shift
    }

    fn check(&self, at: u64, len: u64) -> Result<(), PoolError> {
        let block = u64::from(self.block());
        if !at.is_multiple_of(block) || !len.is_multiple_of(block) {
            return Err(PoolError::Unaligned {
                at,
                len,
                block: self.block(),
            });
        }
        match at.checked_add(len) {
            Some(end) if end <= self.size() => Ok(()),
            _ => Err(PoolError::OutOfRange {
                at,
                len,
                size: self.size(),
            }),
        }
    }

    fn pieces(&self, at: u64, len: u64, step: u64) -> impl Iterator<Item = Piece> {
        let shift = self.shared().namespace.shift;
        (0..len).step_by(step as usize).map(move |offset| {
            let n = (len - offset).min(step);
            Piece {
                lba: (at + offset) >> shift,
                blocks: (n >> shift) as u32,
                offset: offset as usize,
                len: n as usize,
            }
        })
    }

    fn run(&self, works: Vec<Work>, finish: Finish) {
        let op = Op::new(works.len(), finish);
        self.shared().submit(&op, works);
    }

    fn later<T: Send + 'static>(
        &self,
        done: impl FnOnce(T) + Send + 'static,
    ) -> impl FnOnce(T) + Send + 'static {
        let jobs = self.shared().completions.clone();
        move |outcome| {
            let _ = jobs.send(Box::new(move || done(outcome)));
        }
    }

    /// `done` runs once, on one of the volume's few completion threads, never on the caller's.
    pub fn read_then(
        &self,
        at: u64,
        len: usize,
        done: impl FnOnce(Result<Vec<u8>, PoolError>) + Send + 'static,
    ) {
        self.read_into(at, len, self.later(done));
    }

    /// Reads `into.len()` bytes at `at` into `into`, and hands the same buffer
    /// back filled: no buffer is allocated for the read. A failed read drops it.
    /// `done` runs once, on one of the volume's few completion threads, never on the caller's.
    pub fn read_into_then(
        &self,
        at: u64,
        into: Vec<u8>,
        done: impl FnOnce(Result<Vec<u8>, PoolError>) + Send + 'static,
    ) {
        self.read_into_buffer(at, BytesMut::from(Bytes::from(into)), self.later(done));
    }

    /// `done` runs once, on one of the volume's few completion threads, never on the caller's.
    pub fn write_then(
        &self,
        at: u64,
        data: Arc<[u8]>,
        done: impl FnOnce(Result<(), PoolError>) + Send + 'static,
    ) {
        self.write_from(at, Bytes::from_owner(data), self.later(done));
    }

    /// Writes `data` at `at` without copying it: the volume holds a share of
    /// it until the write is done, and lets go of it before `done` is told.
    /// `done` runs once, on one of the volume's few completion threads, never on the caller's.
    pub fn write_bytes_then(
        &self,
        at: u64,
        data: Bytes,
        done: impl FnOnce(Result<(), PoolError>) + Send + 'static,
    ) {
        self.write_from(at, data, self.later(done));
    }

    fn read_into(
        &self,
        at: u64,
        len: usize,
        done: impl FnOnce(Result<Vec<u8>, PoolError>) + Send + 'static,
    ) {
        self.read_into_buffer(at, BytesMut::zeroed(len), done);
    }

    fn read_into_buffer(
        &self,
        at: u64,
        mut whole: BytesMut,
        done: impl FnOnce(Result<Vec<u8>, PoolError>) + Send + 'static,
    ) {
        let len = whole.len();
        if let Err(e) = self.check(at, len as u64) {
            return done(Err(e));
        }
        if len == 0 {
            return done(Ok(Vec::from(whole)));
        }
        let works = self
            .pieces(at, len as u64, self.shared().limits.transfer)
            .map(|p| Work::Read {
                lba: p.lba,
                blocks: p.blocks,
                into: whole.split_to(p.len),
            })
            .collect();
        self.run(works, Finish::Read(Box::new(done)));
    }

    fn write_from(
        &self,
        at: u64,
        data: Bytes,
        done: impl FnOnce(Result<(), PoolError>) + Send + 'static,
    ) {
        if let Err(e) = self.check(at, data.len() as u64) {
            return done(Err(e));
        }
        if data.is_empty() {
            return done(Ok(()));
        }
        let works = self
            .pieces(at, data.len() as u64, self.shared().limits.transfer)
            .map(|p| Work::Write {
                lba: p.lba,
                blocks: p.blocks,
                data: data.clone(),
                start: p.offset,
                len: p.len,
            })
            .collect();
        self.run(works, Finish::Done(Box::new(done)));
    }

    fn write_zeroes_then(
        &self,
        at: u64,
        len: u64,
        done: impl FnOnce(Result<(), PoolError>) + Send + 'static,
    ) {
        if let Err(e) = self.check(at, len) {
            return done(Err(e));
        }
        if len == 0 {
            return done(Ok(()));
        }
        let shared = self.shared();
        let works = match shared.limits.zeroes {
            Zeroes::Command { largest } => self
                .pieces(at, len, largest)
                .map(|p| Work::Zeroes {
                    lba: p.lba,
                    blocks: p.blocks,
                })
                .collect(),
            Zeroes::Written => self
                .pieces(at, len, shared.limits.transfer)
                .map(|p| Work::Write {
                    lba: p.lba,
                    blocks: p.blocks,
                    data: shared.zeroes.clone(),
                    start: 0,
                    len: p.len,
                })
                .collect(),
        };
        self.run(works, Finish::Done(Box::new(done)));
    }

    fn flush_then(&self, done: impl FnOnce(Result<(), PoolError>) + Send + 'static) {
        let works = self.shared().flush_works();
        if works.is_empty() {
            return done(Ok(()));
        }
        self.run(works, Finish::Done(Box::new(done)));
    }

    /// # Errors
    /// `Unaligned` or `OutOfRange` for a range that is not whole blocks inside the volume; otherwise
    /// `Refused`, `TimedOut`, `Lost` or `Unavailable` for the first command that failed for good.
    pub fn read(&self, at: u64, into: &mut [u8]) -> Result<(), PoolError> {
        let data = wait(|done| self.read_into(at, into.len(), done))?;
        into.copy_from_slice(&data);
        Ok(())
    }

    /// # Errors
    /// As [`PoolVolume::read`]. A write is safe only once a later [`PoolVolume::flush`] has succeeded.
    pub fn write(&self, at: u64, data: &[u8]) -> Result<(), PoolError> {
        let data = Bytes::copy_from_slice(data);
        wait(|done| self.write_from(at, data, done))
    }

    /// # Errors
    /// As [`PoolVolume::write`].
    pub fn write_zeroes(&self, at: u64, len: u64) -> Result<(), PoolError> {
        wait(|done| self.write_zeroes_then(at, len, done))
    }

    /// Flushes every controller that completed a write since its last flush.
    ///
    /// # Errors
    /// `Unflushed` when such a controller was lost first: what was written through it may not be safe.
    pub fn flush(&self) -> Result<(), PoolError> {
        wait(|done| self.flush_then(done))
    }
}

#[derive(Clone, Debug)]
pub struct Identified {
    pub path: SocketAddr,
    pub cntlid: u16,
    pub cap: u64,
    pub cpda: u8,
    pub max_h2c_data: u32,
    pub queues: u16,
    pub largest_transfer: Option<u64>,
    pub largest_zeroes: Option<u64>,
    pub controller: ControllerIdentity,
    pub namespaces: Vec<NamespaceIdentity>,
}

/// What one controller at `path` says about itself and every namespace it shows, without touching their blocks.
///
/// # Errors
/// `Unreachable` when the controller cannot be set up or does not answer.
pub fn identify(
    target: &Target,
    path: SocketAddr,
    timeout: Duration,
) -> Result<Identified, PoolError> {
    let unreachable = |fault| PoolError::Unreachable { path, fault };
    let mut c = Controller::connect(target, path, KATO, timeout, QUEUES).map_err(unreachable)?;
    let namespaces = c.namespaces().map_err(unreachable)?;
    let ic = c.ic();
    Ok(Identified {
        path,
        cntlid: c.cntlid,
        cap: c.cap,
        cpda: ic.cpda,
        max_h2c_data: ic.max_h2c_data,
        queues: c.queues,
        largest_transfer: c.largest_transfer(),
        largest_zeroes: c.largest_zeroes(),
        controller: c.identity.clone(),
        namespaces,
    })
}
