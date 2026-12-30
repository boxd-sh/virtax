//! Laying a coming machine's pages into its memory here: each call's chunks
//! on a thread of its own, so that the call reads its next chunk while the
//! one before is laid, and a chunk of many runs is laid in one go.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};

use super::{Cluster, Processes, Shared, lock};
use crate::names::MachineId;

impl<C: Cluster, P: Processes> Shared<C, P> {
    /// The attempt machine `id`'s move is expected under here.
    pub(super) fn attempt_of(&self, id: &MachineId) -> Attempt {
        Arc::clone(lock(&self.attempts).entry(id.clone()).or_default())
    }

    /// Has machine `id`'s move expected under `attempt` from now on, or
    /// under none once it is forgotten: a call of another attempt lays no
    /// chunk after this returns, nor one of any once it is forgotten. A chunk
    /// being laid is laid first; when that takes over [`LAY_BOUND`], as a
    /// write stuck in the kernel would, this fails saying so, with no runtime
    /// thread held behind it.
    pub(super) async fn expect_attempt(
        &self,
        id: &MachineId,
        attempt: Option<String>,
    ) -> anyhow::Result<()> {
        let expecting = {
            let mut attempts = lock(&self.attempts);
            let expecting = Arc::clone(attempts.entry(id.clone()).or_default());
            *expecting
                .now
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Expected { attempt, again: 0 };
            expecting
        };
        settle_within(
            &expecting,
            "the attempt expected here changed, and a chunk laid under the one before may still be written",
        )
        .await
    }

    /// Forgets the attempt of every machine that nothing expects here any
    /// more, whose move was forgotten (`now` names no attempt) and under which
    /// no chunk is being written: a call of any earlier attempt checks against
    /// one that names none, as it would against the one forgotten, and lays
    /// nothing. Done under the same lock a new attempt is set under, so an
    /// attempt set now is never forgotten.
    pub(super) fn forget_attempts(&self) {
        let expecting = lock(&self.expecting);
        lock(&self.attempts)
            .retain(|id, attempt| expecting.contains_key(id) || !attempt.forgettable());
    }
}

/// One chunk as a call reads it: its data at `at`, or `zeros` bytes of zeros
/// there, or, when `runs` is not empty, each of its runs in turn.
pub struct Chunk {
    pub at: u64,
    pub data: bytes::Bytes,
    pub zeros: u64,
    pub runs: Vec<crate::proto::Run>,
}

/// What a call's chunks laid, and how long laying them took.
#[derive(Debug, Default, Clone, Copy)]
pub struct Laid {
    pub bytes: u64,
    pub took: Duration,
}

/// The attempt of a coming machine's move whose pages may be laid here now:
/// none once the move is forgotten. A new attempt takes it for writing, so a
/// call of an earlier attempt lays no chunk once the new one has begun.
pub type Attempt = Arc<Expecting>;

/// What a coming machine's move is expected under, changed at once, and the
/// chunks being laid under it: each chunk is checked against what is
/// expected and written while `laying` is held for reading, so a change that
/// then waits for `laying` knows no chunk checked before it is still being
/// written, and no chunk after it is laid under what it replaced, even when
/// that wait gives up behind a write stuck in the kernel.
#[derive(Debug, Default)]
pub struct Expecting {
    now: std::sync::Mutex<Expected>,
    laying: std::sync::RwLock<()>,
}

impl Expecting {
    /// Names no attempt, and no chunk is being written under it.
    fn forgettable(&self) -> bool {
        self.now().attempt.is_none()
            && matches!(
                self.laying.try_write(),
                Ok(_) | Err(std::sync::TryLockError::Poisoned(_))
            )
    }

    fn now(&self) -> Expected {
        self.now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Held as a chunk being laid under this attempt holds it.
    #[cfg(test)]
    pub(super) fn laying_a_chunk(&self) -> std::sync::RwLockReadGuard<'_, ()> {
        self.laying
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The attempt a coming machine's move is expected under, and how many
/// times its rounds were sent again on a fresh connection: a call that names
/// fewer lays no chunk once a call naming more has begun.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Expected {
    pub attempt: Option<String>,
    pub again: u32,
}

/// One of this worker's own bounds on taking a call's chunks ran out: the
/// worker the call comes from may send the round again on a fresh connection.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Bound(pub String);

/// How long a call waits for the laying thread to take a chunk, or to end,
/// and for calls sent before it to stop laying, before it fails naming what
/// the thread lays.
#[cfg(not(test))]
pub const LAY_BOUND: Duration = Duration::from_secs(10);
#[cfg(test)]
pub const LAY_BOUND: Duration = Duration::from_secs(2);

/// Has calls of the move expected under `attempt` that name fewer than
/// `again` lay nothing more, once any chunk such a call lays now is laid:
/// fails when the move is not expected under `attempt`, when a call naming
/// more has begun, or when a call sent before still lays after
/// [`LAY_BOUND`].
pub async fn begin_again(expected: &Attempt, attempt: &str, again: u32) -> anyhow::Result<()> {
    let attempt = attempt.to_owned();
    change_within(
        expected,
        "a call sent before the rounds were sent again may still lay",
        move |expected| {
            if attempt.is_empty() || expected.attempt.as_deref() != Some(attempt.as_str()) {
                return Ok(());
            }
            match expected.again.cmp(&again) {
                std::cmp::Ordering::Less => {
                    expected.again = again;
                    Ok(())
                }
                std::cmp::Ordering::Equal => Ok(()),
                std::cmp::Ordering::Greater => Err(anyhow!(
                    "a call sent before the move's rounds were sent again for the {} time: its pages are not laid",
                    expected.again
                )),
            }
        },
    )
    .await
}

/// Waits, on a blocking thread and at most [`LAY_BOUND`], until no chunk is
/// being written under `expecting`: a new attempt's regions are mapped under
/// the machine's memory name only then, so that no run of an earlier
/// attempt's chunk, written by that name, lands in them.
pub async fn drained(expecting: &Attempt) -> anyhow::Result<()> {
    let expecting = Arc::clone(expecting);
    let drained = tokio::task::spawn_blocking(move || {
        drop(
            expecting
                .laying
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    });
    tokio::time::timeout(LAY_BOUND, drained)
        .await
        .map_err(|_| {
            anyhow!(
                "a chunk of an earlier attempt's pages is still being written after {} s: no region of this attempt is made under the machine's memory name",
                LAY_BOUND.as_secs()
            )
        })?
        .map_err(anyhow::Error::from)
}

/// Changes what a coming machine's move is expected under at once, then
/// waits, on a blocking thread and at most [`LAY_BOUND`], until no chunk
/// checked against what it replaced is still being written; past the bound
/// it fails saying `otherwise`, the change made all the same. A wait given
/// up behind a write stuck in the kernel keeps its blocking thread until that
/// write ends.
async fn change_within(
    expecting: &Attempt,
    otherwise: &'static str,
    change: impl FnOnce(&mut Expected) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    change(
        &mut expecting
            .now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )?;
    settle_within(expecting, otherwise).await
}

/// Waits, on a blocking thread and at most [`LAY_BOUND`], until no chunk
/// checked against what `expecting` was before its last change is still
/// being written; past the bound it fails saying `otherwise`.
async fn settle_within(expecting: &Attempt, otherwise: &'static str) -> anyhow::Result<()> {
    let expecting = Arc::clone(expecting);
    let drained = tokio::task::spawn_blocking(move || {
        drop(
            expecting
                .laying
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    });
    match tokio::time::timeout(LAY_BOUND, drained).await {
        Ok(drained) => drained.map_err(anyhow::Error::from),
        Err(_) => Err(anyhow::Error::new(Bound(format!(
            "a chunk of the move's pages is still being written after {} s: {otherwise}",
            LAY_BOUND.as_secs()
        )))),
    }
}

/// The laying of one call's chunks, on a thread of its own.
pub struct Laying {
    now: Arc<Now>,
    begun: Instant,
    sending: tokio::sync::mpsc::Sender<Chunk>,
    thread: tokio::task::JoinHandle<anyhow::Result<Laid>>,
}

/// Chunks read ahead of the one being laid.
const AHEAD: usize = 2;

impl Laying {
    /// Lays a call's chunks into memory `name` while `attempt` is the
    /// attempt the move is expected under, which the call named as `ours`,
    /// with no call begun since that names more than `again` times sent
    /// again. A call that names no attempt, from a worker older than attempts
    /// on pages, is laid as before.
    pub fn start(
        memory: Arc<dyn crate::memory::Memory>,
        name: String,
        attempt: Attempt,
        ours: String,
        again: u32,
    ) -> Self {
        let (sending, mut chunks) = tokio::sync::mpsc::channel::<Chunk>(AHEAD);
        let now = Arc::new(Now::default());
        let laying = Arc::clone(&now);
        let begun = Instant::now();
        let thread = tokio::task::spawn_blocking(move || {
            let mut laid = Laid::default();
            while let Some(chunk) = chunks.blocking_recv() {
                let in_flight = attempt
                    .laying
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let still = || -> anyhow::Result<()> {
                    let expected = attempt.now();
                    if !ours.is_empty()
                        && (expected.attempt.as_deref() != Some(ours.as_str())
                            || expected.again != again)
                    {
                        bail!(
                            "attempt {ours:?}, sent again {again} times, is not what is expected here ({:?}, sent again {} times): its pages are not laid",
                            expected.attempt,
                            expected.again
                        );
                    }
                    Ok(())
                };
                still()?;
                let started = Instant::now();
                laying.lays(&chunk, begun);
                let into = Named {
                    memory: memory.as_ref(),
                    name: &name,
                    still: &still,
                };
                laid.bytes += lay(&into, chunk)?;
                laying.laid();
                laid.took += started.elapsed();
                drop(in_flight);
            }
            Ok(laid)
        });
        Self {
            sending,
            thread,
            now,
            begun,
        }
    }

    /// Hands a chunk to the laying thread, waiting while it is `AHEAD`
    /// chunks behind, at most [`LAY_BOUND`]; when that thread has stopped,
    /// its failure.
    pub async fn lay(&mut self, chunk: Chunk) -> anyhow::Result<()> {
        match tokio::time::timeout(LAY_BOUND, self.sending.send(chunk)).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(_)) => {}
            Err(_) => {
                return Err(anyhow::Error::new(Bound(format!(
                    "the laying thread took no chunk for {} s: {}",
                    LAY_BOUND.as_secs(),
                    self.now.says(self.begun)
                ))));
            }
        }
        let (sending, _) = tokio::sync::mpsc::channel(1);
        let stopped = std::mem::replace(&mut self.sending, sending);
        drop(stopped);
        match (&mut self.thread).await {
            Ok(Err(error)) => Err(error),
            Ok(Ok(_)) => Err(anyhow!("laying the coming machine's pages stopped early")),
            Err(error) => {
                Err(anyhow::Error::from(error)
                    .context("laying the coming machine's pages ended early"))
            }
        }
    }

    /// Waits until every chunk handed over is laid, at most [`LAY_BOUND`].
    pub async fn done(self) -> anyhow::Result<Laid> {
        drop(self.sending);
        tokio::time::timeout(LAY_BOUND, self.thread)
            .await
            .map_err(|_| {
                anyhow::Error::new(Bound(format!(
                    "the laying thread did not end within {} s: {}",
                    LAY_BOUND.as_secs(),
                    self.now.says(self.begun)
                )))
            })?
            .context("laying the coming machine's pages ended early")?
    }
}

/// What a laying thread lays now, for a call that waits on it to name it.
#[derive(Default)]
struct Now {
    at: AtomicU64,
    runs: AtomicU64,
    bytes: AtomicU64,
    since: AtomicU64,
    laid: AtomicU64,
    laying: AtomicBool,
}

impl Now {
    fn lays(&self, chunk: &Chunk, begun: Instant) {
        self.at.store(chunk.at, Ordering::Relaxed);
        self.runs.store(chunk.runs.len() as u64, Ordering::Relaxed);
        self.bytes.store(chunk.data.len() as u64, Ordering::Relaxed);
        self.since.store(
            u64::try_from(begun.elapsed().as_nanos()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
        self.laying.store(true, Ordering::Relaxed);
    }

    fn laid(&self) {
        self.laid.fetch_add(1, Ordering::Relaxed);
        self.laying.store(false, Ordering::Relaxed);
    }

    fn says(&self, begun: Instant) -> String {
        let laid = self.laid.load(Ordering::Relaxed);
        if !self.laying.load(Ordering::Relaxed) {
            return format!("it lays nothing now, after {laid} chunks");
        }
        let since = begun
            .elapsed()
            .saturating_sub(Duration::from_nanos(self.since.load(Ordering::Relaxed)));
        format!(
            "it lays the chunk at {:#x} ({} runs, {} bytes) since {} ms, after {laid} chunks",
            self.at.load(Ordering::Relaxed),
            self.runs.load(Ordering::Relaxed),
            self.bytes.load(Ordering::Relaxed),
            since.as_millis()
        )
    }
}

/// Where a chunk is laid.
trait Target {
    fn write(&self, at: u64, data: &[u8]) -> anyhow::Result<()>;
    fn zero(&self, at: u64, len: u64) -> anyhow::Result<()>;
}

/// A coming machine's memory here, by its name.
struct Named<'a> {
    memory: &'a dyn crate::memory::Memory,
    name: &'a str,
    /// Fails once the chunk's attempt is no longer expected: checked before
    /// every run, so that the rest of a chunk is not written by the memory's
    /// name once another attempt may have regions there.
    still: &'a dyn Fn() -> anyhow::Result<()>,
}

impl Target for Named<'_> {
    fn write(&self, at: u64, data: &[u8]) -> anyhow::Result<()> {
        (self.still)()?;
        self.memory.write(self.name, at, data)
    }

    fn zero(&self, at: u64, len: u64) -> anyhow::Result<()> {
        (self.still)()?;
        self.memory.zero(self.name, at, len)
    }
}

/// Lays one chunk; answers the bytes laid, zeros included.
fn lay(memory: &dyn Target, chunk: Chunk) -> anyhow::Result<u64> {
    if chunk.runs.is_empty() {
        if chunk.data.is_empty() {
            if chunk.zeros > 0 {
                memory.zero(chunk.at, chunk.zeros)?;
            }
            return Ok(chunk.zeros);
        }
        memory.write(chunk.at, &chunk.data)?;
        return Ok(chunk.data.len() as u64);
    }
    let mut offset = 0usize;
    let mut bytes = 0;
    for run in &chunk.runs {
        if run.zeros {
            memory.zero(run.at, run.len)?;
        } else {
            let len = usize::try_from(run.len)?;
            let part = chunk
                .data
                .get(offset..offset + len)
                .ok_or_else(|| anyhow!("a chunk whose runs name more bytes than it carries"))?;
            memory.write(run.at, part)?;
            offset += len;
        }
        bytes += run.len;
    }
    if offset != chunk.data.len() {
        bail!(
            "a chunk carries {} bytes and its runs name {offset}",
            chunk.data.len()
        );
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Taken(std::sync::Mutex<Vec<(u64, Vec<u8>)>>);

    impl Taken {
        fn taken(&self) -> Vec<(u64, Vec<u8>)> {
            self.0.lock().unwrap().clone()
        }
    }

    impl Target for Taken {
        fn write(&self, at: u64, data: &[u8]) -> anyhow::Result<()> {
            self.0.lock().unwrap().push((at, data.to_vec()));
            Ok(())
        }

        fn zero(&self, at: u64, len: u64) -> anyhow::Result<()> {
            self.0
                .lock()
                .unwrap()
                .push((at, vec![0; usize::try_from(len)?]));
            Ok(())
        }
    }

    #[test]
    fn a_chunk_of_runs_is_laid_run_by_run_from_its_data_in_turn() {
        let memory = Taken::default();
        let laid = lay(
            &memory,
            Chunk {
                at: 0,
                data: [vec![1u8; 4096], vec![2u8; 8192]].concat().into(),
                zeros: 0,
                runs: vec![
                    crate::proto::Run {
                        at: 0,
                        len: 4096,
                        zeros: false,
                    },
                    crate::proto::Run {
                        at: 16384,
                        len: 4096,
                        zeros: true,
                    },
                    crate::proto::Run {
                        at: 40960,
                        len: 8192,
                        zeros: false,
                    },
                ],
            },
        )
        .expect("laid");
        assert_eq!(laid, 16384);
        assert_eq!(
            memory.taken(),
            vec![
                (0, vec![1u8; 4096]),
                (16384, vec![0u8; 4096]),
                (40960, vec![2u8; 8192]),
            ]
        );
    }

    #[test]
    fn a_chunk_whose_runs_and_data_differ_is_refused() {
        let memory = Taken::default();
        let run = |len| crate::proto::Run {
            at: 0,
            len,
            zeros: false,
        };
        for (data, runs) in [(4096, vec![run(8192)]), (8192, vec![run(4096)])] {
            let laid = lay(
                &memory,
                Chunk {
                    at: 0,
                    data: vec![1; data].into(),
                    zeros: 0,
                    runs,
                },
            );
            assert!(laid.is_err(), "{data} bytes against their runs");
        }
    }
}
