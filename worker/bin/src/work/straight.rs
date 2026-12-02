//! A moving machine's memory sent straight to the worker it moves to, in
//! rounds, while it runs: what each round carries, how it is cut and sent, and
//! the rule that ends the rounds.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::anyhow;

use crate::memory::PagesOut;

/// A guest page.
pub const PAGE: u64 = 4096;
/// The most a sender takes at once, and the most one chunk carries.
pub const UNIT: u64 = 2 << 20;
/// How many calls carry a round at once.
pub const STREAMS: usize = 8;
/// Rounds at most before the switch.
pub const MOST_ROUNDS: u32 = 30;
/// How long the switch holds the machine still, when the configuration does
/// not say.
pub const STILL: Duration = Duration::from_millis(50);
/// What the switch costs besides sending the last pages, until it is
/// measured: boxd measured its own at 30 ms.
pub const SWITCH_FIXED: Duration = Duration::from_millis(30);

/// A run of a machine's memory: where it starts in the machine's memory, and
/// its bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub at: u64,
    pub len: u64,
}

/// What comes after a round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Round,
    Switch(&'static str),
}

/// boxd's rule: switch once what is left would take no longer than `still`
/// leaves after `fixed`, at the rate the last round ran at; or after
/// `most` rounds; or when, from round 3 on, a round shrank what is left by
/// less than a tenth, since then it does not converge (the caller slows the
/// machine, or calls the move off).
pub fn next(
    round: u32,
    left: u64,
    before: Option<u64>,
    bytes_per_second: f64,
    still: Duration,
    fixed: Duration,
    most: u32,
) -> Next {
    if left == 0 {
        return Next::Switch("nothing written");
    }
    let budget = still.saturating_sub(fixed);
    if bytes_per_second > 0.0 && left as f64 / bytes_per_second <= budget.as_secs_f64() {
        return Next::Switch("converged");
    }
    if round + 1 >= most {
        return Next::Switch("most rounds");
    }
    if round >= 3 && before.is_some_and(|before| left.saturating_mul(10) > before.saturating_mul(9))
    {
        return Next::Switch("not converging");
    }
    Next::Round
}

/// `runs`, merged where they touch and cut into pieces of at most [`UNIT`]
/// bytes, page aligned, in order.
pub fn units(runs: &[Run]) -> Vec<Run> {
    let mut sorted: Vec<Run> = runs.iter().copied().filter(|run| run.len > 0).collect();
    sorted.sort_by_key(|run| run.at);
    let mut merged: Vec<Run> = Vec::new();
    for run in sorted {
        match merged.last_mut() {
            Some(last) if run.at <= last.at + last.len => {
                let end = (run.at + run.len).max(last.at + last.len);
                last.len = end - last.at;
            }
            _ => merged.push(run),
        }
    }
    let mut out = Vec::new();
    for run in merged {
        let mut done = 0;
        while done < run.len {
            let len = (run.len - done).min(UNIT);
            out.push(Run {
                at: run.at + done,
                len,
            });
            done += len;
        }
    }
    out
}

/// A piece of a unit as it goes on the wire: pages, or a run of zeros only
/// named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Data { at: u64, data: Vec<u8> },
    Zeros { at: u64, len: u64 },
}

fn all_zero(page: &[u8]) -> bool {
    page.iter().all(|byte| *byte == 0)
}

/// The pages of `bytes`, which lie at `at`: runs of pages that are not all
/// zeros as data, and runs that are as zeros.
pub fn pieces(at: u64, bytes: &[u8]) -> Vec<Piece> {
    let mut out = Vec::new();
    let page = PAGE as usize;
    let mut start = 0usize;
    let mut zero_run: Option<bool> = None;
    let mut offset = 0usize;
    while offset < bytes.len() {
        let end = (offset + page).min(bytes.len());
        let zero = all_zero(&bytes[offset..end]);
        match zero_run {
            Some(was) if was != zero => {
                out.push(piece(at, bytes, start, offset, was));
                start = offset;
            }
            _ => {}
        }
        zero_run = Some(zero);
        offset = end;
    }
    if let Some(was) = zero_run {
        out.push(piece(at, bytes, start, bytes.len(), was));
    }
    out
}

fn piece(at: u64, bytes: &[u8], start: usize, end: usize, zero: bool) -> Piece {
    let at = at + start as u64;
    if zero {
        Piece::Zeros {
            at,
            len: (end - start) as u64,
        }
    } else {
        Piece::Data {
            at,
            data: bytes[start..end].to_vec(),
        }
    }
}

/// What a round carried.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sent {
    pub data: u64,
    pub zeros: u64,
    pub took: Duration,
}

impl Sent {
    /// Bytes a second, zeros named included: what the rule goes by.
    pub fn rate(&self) -> f64 {
        let seconds = self.took.as_secs_f64();
        if seconds > 0.0 {
            (self.data + self.zeros) as f64 / seconds
        } else {
            0.0
        }
    }
}

/// Sends one round: `units` read out of `memory` and taken in turn by
/// [`STREAMS`] calls of `peer.pages`; the round is held when every call has
/// answered. The first chunk of each call names the machine and the round,
/// and in round 0 the frozen layers its pages stand for.
pub async fn send_round(
    peer: &crate::peers::Client,
    memory: Arc<dyn PagesOut>,
    units: Vec<Run>,
    machine: &str,
    round: u32,
    over: &str,
) -> anyhow::Result<Sent> {
    let started = Instant::now();
    let units = Arc::new(units);
    let next = Arc::new(AtomicUsize::new(0));
    let data = Arc::new(AtomicU64::new(0));
    let zeros = Arc::new(AtomicU64::new(0));
    let mut calls = Vec::new();
    for _ in 0..STREAMS.min(units.len().max(1)) {
        let (sending, chunks) = tokio::sync::mpsc::channel::<crate::proto::PageChunk>(4);
        let mut peer = peer.clone();
        let call = tokio::spawn(async move {
            peer.pages(tokio_stream::wrappers::ReceiverStream::new(chunks))
                .await
                .map(tonic::Response::into_inner)
        });
        let (units, next, data, zeros, memory) = (
            Arc::clone(&units),
            Arc::clone(&next),
            Arc::clone(&data),
            Arc::clone(&zeros),
            Arc::clone(&memory),
        );
        let (machine, over) = (machine.to_owned(), over.to_owned());
        let feeding = tokio::spawn(async move {
            let mut first = true;
            let mut buffer = vec![0u8; UNIT as usize];
            loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(unit) = units.get(index).copied() else {
                    break;
                };
                let bytes = &mut buffer[..unit.len as usize];
                memory.read(unit.at, bytes)?;
                for piece in pieces(unit.at, bytes) {
                    let mut chunk = crate::proto::PageChunk::default();
                    if first {
                        chunk.machine.clone_from(&machine);
                        chunk.round = round;
                        if round == 0 {
                            chunk.over.clone_from(&over);
                        }
                        first = false;
                    }
                    match piece {
                        Piece::Data { at, data: pages } => {
                            data.fetch_add(pages.len() as u64, Ordering::Relaxed);
                            chunk.at = at;
                            chunk.data = pages;
                        }
                        Piece::Zeros { at, len } => {
                            zeros.fetch_add(len, Ordering::Relaxed);
                            chunk.at = at;
                            chunk.zeros = len;
                        }
                    }
                    sending
                        .send(chunk)
                        .await
                        .map_err(|_| anyhow!("the call that carries round {round} ended early"))?;
                }
            }
            if first {
                let chunk = crate::proto::PageChunk {
                    machine,
                    round,
                    over: if round == 0 { over } else { String::new() },
                    ..Default::default()
                };
                let _ = sending.send(chunk).await;
            }
            anyhow::Ok(())
        });
        calls.push((feeding, call));
    }
    for (feeding, call) in calls {
        feeding.await??;
        call.await?.map_err(|status| {
            anyhow!(
                "the other worker did not hold round {round}: {}",
                status.message()
            )
        })?;
    }
    Ok(Sent {
        data: data.load(Ordering::Relaxed),
        zeros: zeros.load(Ordering::Relaxed),
        took: started.elapsed(),
    })
}

/// Sends the last of a machine held still: its state in the first chunk, then
/// `units` read out of `memory`, on one call of `peer.last`. Answers what it
/// sent and how long the other worker says it took to have the machine ready.
pub async fn send_last(
    peer: &crate::peers::Client,
    memory: Arc<dyn PagesOut>,
    units: Vec<Run>,
    machine: &str,
    state: Vec<u8>,
) -> anyhow::Result<(Sent, u64)> {
    let started = Instant::now();
    let (sending, chunks) = tokio::sync::mpsc::channel::<crate::proto::LastChunk>(8);
    let mut peer = peer.clone();
    let call = tokio::spawn(async move {
        peer.last(tokio_stream::wrappers::ReceiverStream::new(chunks))
            .await
            .map(tonic::Response::into_inner)
    });
    let mut sent = Sent::default();
    let first = crate::proto::LastChunk {
        machine: machine.to_owned(),
        state,
        ..Default::default()
    };
    sending
        .send(first)
        .await
        .map_err(|_| anyhow!("the call that carries the last of the machine ended early"))?;
    let mut buffer = vec![0u8; UNIT as usize];
    for unit in units {
        let bytes = &mut buffer[..unit.len as usize];
        memory.read(unit.at, bytes)?;
        for piece in pieces(unit.at, bytes) {
            let chunk = match piece {
                Piece::Data { at, data } => {
                    sent.data += data.len() as u64;
                    crate::proto::LastChunk {
                        at,
                        data,
                        ..Default::default()
                    }
                }
                Piece::Zeros { at, len } => {
                    sent.zeros += len;
                    crate::proto::LastChunk {
                        at,
                        zeros: len,
                        ..Default::default()
                    }
                }
            };
            sending.send(chunk).await.map_err(|_| {
                anyhow!("the call that carries the last of the machine ended early")
            })?;
        }
    }
    drop(sending);
    let ready = call.await?.map_err(|status| {
        anyhow!(
            "the other worker did not take the last of the machine: {}",
            status.message()
        )
    })?;
    sent.took = started.elapsed();
    Ok((sent, ready.ready_us))
}

/// Reads through `inner` and counts how long the reads took, so that a round
/// can say how much of it was reading.
pub struct Timed {
    pub inner: Arc<dyn PagesOut>,
    pub took_ns: AtomicU64,
}

impl Timed {
    pub fn new(inner: Arc<dyn PagesOut>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            took_ns: AtomicU64::new(0),
        })
    }

    /// How long the reads took since this was last asked.
    pub fn taken(&self) -> Duration {
        Duration::from_nanos(self.took_ns.swap(0, Ordering::Relaxed))
    }
}

impl PagesOut for Timed {
    fn read(&self, at: u64, into: &mut [u8]) -> anyhow::Result<()> {
        let started = Instant::now();
        let read = self.inner.read(at, into);
        self.took_ns.fetch_add(
            u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
        read
    }
}

/// A machine's memory read region by region through the host module, without
/// its vmm, while it runs: what the module answers as zeros is made zeros.
pub struct ByRegion {
    pub memory: Arc<dyn crate::memory::Memory>,
    /// Each region: its name, where it starts in the machine's memory, its
    /// size.
    pub regions: Vec<(crate::names::RegionName, u64, u64)>,
}

impl PagesOut for ByRegion {
    fn read(&self, at: u64, into: &mut [u8]) -> anyhow::Result<()> {
        let mut done = 0usize;
        while done < into.len() {
            let here = at + done as u64;
            let (name, start, size) = self
                .regions
                .iter()
                .find(|(_, start, size)| here >= *start && here < start + size)
                .ok_or_else(|| anyhow!("no region of the machine holds its memory at {here}"))?;
            let len = usize::try_from(start + size - here)?.min(into.len() - done);
            let part = &mut into[done..done + len];
            let from = here - start;
            let zeros = self
                .memory
                .read(name, from, part)?
                .ok_or_else(|| anyhow!("the host module cannot read a region"))?;
            for (zero, length) in zeros {
                let first = usize::try_from(zero.saturating_sub(from))?;
                let end = (first + usize::try_from(length)?).min(part.len());
                part[first.min(end)..end].fill(0);
            }
            done += len;
        }
        Ok(())
    }
}
