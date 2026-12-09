//! Keeps the state on disk on a thread of its own, so that applying never
//! waits for a keep: it is handed a version readers already hold, and writes
//! its position, membership and state in one transaction.

use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use openraft::type_config::alias::{LogIdOf, StoredMembershipOf};
use prost::Message;
use rusqlite::{Connection, TransactionBehavior, params};

use super::super::{Types, io};
use crate::proto::State;

/// A state as applied up to `applied`, with the membership at that entry:
/// the very version readers were handed, shared and never copied for a keep.
#[derive(Clone)]
pub(super) struct Version {
    pub(super) applied: Option<LogIdOf<Types>>,
    pub(super) membership: StoredMembershipOf<Types>,
    pub(super) state: Arc<State>,
}

/// What the last keep that ended well wrote, and where the replay bases
/// stand on disk with it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Committed {
    pub(super) on_disk: Option<LogIdOf<Types>>,
    pub(super) base: Option<u64>,
    pub(super) next: Option<u64>,
    pub(super) bytes: usize,
}

impl Committed {
    pub(super) fn index(&self) -> Option<u64> {
        self.on_disk.as_ref().map(|id| id.index)
    }
}

/// How the replay bases are taken with a keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Bases {
    /// From where they stand on disk.
    Follow,
    /// Anew from this keep on: the state was replaced whole.
    Anew,
}

/// A keep asked for: of whatever version readers hold when it starts.
struct Asked {
    bases: Bases,
    stride: u64,
    asked: u64,
}

struct Order {
    version: Version,
    bases: Bases,
    stride: u64,
}

#[derive(Default)]
struct Slot {
    /// The version readers hold: the keeper takes it as a keep starts, and
    /// holds no other, so it never keeps a copy that readers let go of from
    /// being brought up to date again.
    latest: Option<Version>,
    pending: Option<Asked>,
    done: u64,
    committed: Committed,
    failed: Option<String>,
    stopping: bool,
}

struct Inner {
    slot: Mutex<Slot>,
    moved: Condvar,
}

impl Inner {
    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(super) struct Keeper {
    inner: Arc<Inner>,
    thread: Option<JoinHandle<()>>,
    asked: u64,
}

/// How far the log may be purged: one past the replay base when there is one,
/// else one past the kept state.
pub(super) fn purge_bound(kept: Option<&LogIdOf<Types>>, base: Option<u64>) -> u64 {
    let kept = kept.map_or(0, |id| id.index + 1);
    base.map_or(kept, |base| (base + 1).min(kept))
}

impl Keeper {
    /// Starts the keeper over `connection`, from what is on disk now. It
    /// tells the log how far it may be purged through `kept_at`, and only
    /// after a keep is committed.
    pub(super) fn start(
        connection: Arc<Mutex<Connection>>,
        kept_at: Arc<AtomicU64>,
        committed: Committed,
    ) -> io::Result<Self> {
        kept_at.store(
            purge_bound(committed.on_disk.as_ref(), committed.base),
            Ordering::Release,
        );
        let inner = Arc::new(Inner {
            slot: Mutex::new(Slot {
                committed,
                ..Slot::default()
            }),
            moved: Condvar::new(),
        });
        let running = Arc::clone(&inner);
        let thread = std::thread::Builder::new()
            .name(String::from("state-keeper"))
            .spawn(move || keeping(&running, &connection, &kept_at))?;
        Ok(Self {
            inner,
            thread: Some(thread),
            asked: 0,
        })
    }

    /// Tells the keeper the version readers hold now, in place of the one
    /// before, which it lets go of outside its lock.
    pub(super) fn publish(&self, version: Version) {
        let replaced = self.inner.slot().latest.replace(version);
        drop(replaced);
    }

    /// Asks for a keep of the version readers hold when it starts, without
    /// waiting: one asked before it that has not started is the same keep.
    /// Answers what to wait on for it.
    pub(super) fn hand(&mut self, bases: Bases, stride: u64) -> u64 {
        self.asked += 1;
        let asked = self.asked;
        let mut slot = self.inner.slot();
        let bases = match slot.pending.take() {
            Some(Asked {
                bases: Bases::Anew, ..
            }) => Bases::Anew,
            _ => bases,
        };
        slot.pending = Some(Asked {
            bases,
            stride,
            asked,
        });
        drop(slot);
        self.inner.moved.notify_all();
        asked
    }

    /// The newest version handed, to wait on.
    pub(super) fn asked(&self) -> u64 {
        self.asked
    }

    /// Waits until the keep `asked` stands for, or a later one, has ended,
    /// and answers what is on disk; an error when a keep failed.
    pub(super) fn wait(&self, asked: u64) -> io::Result<Committed> {
        let mut slot = self.inner.slot();
        while slot.done < asked && slot.failed.is_none() {
            slot = self
                .inner
                .moved
                .wait(slot)
                .unwrap_or_else(PoisonError::into_inner);
        }
        match &slot.failed {
            Some(failed) => Err(io::Error::other(failed.clone())),
            None => Ok(slot.committed.clone()),
        }
    }

    /// What is on disk now, without waiting; an error when a keep failed.
    pub(super) fn committed(&self) -> io::Result<Committed> {
        let slot = self.inner.slot();
        match &slot.failed {
            Some(failed) => Err(io::Error::other(failed.clone())),
            None => Ok(slot.committed.clone()),
        }
    }

    /// Writes what was handed and ends the thread.
    pub(super) fn stop(&mut self) {
        self.inner.slot().stopping = true;
        self.inner.moved.notify_all();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the state's keeper ended in a panic");
        }
    }
}

impl Drop for Keeper {
    fn drop(&mut self) {
        self.stop();
    }
}

fn keeping(inner: &Inner, connection: &Mutex<Connection>, kept_at: &AtomicU64) {
    loop {
        let (asked, order, before) = {
            let mut slot = inner.slot();
            loop {
                if let Some(wanted) = slot.pending.take() {
                    let order = slot.latest.clone().map(|version| Order {
                        version,
                        bases: wanted.bases,
                        stride: wanted.stride,
                    });
                    break (wanted.asked, order, slot.committed.clone());
                }
                if slot.stopping {
                    return;
                }
                slot = inner
                    .moved
                    .wait(slot)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        let written = match order {
            Some(order) => written(connection, encoded(order), &before),
            None => Ok(before),
        };
        let mut slot = inner.slot();
        match written {
            Ok(committed) => {
                kept_at.store(
                    purge_bound(committed.on_disk.as_ref(), committed.base),
                    Ordering::Release,
                );
                slot.committed = committed;
            }
            Err(error) => {
                tracing::error!(%error, "the state could not be kept");
                slot.failed = Some(format!("the state could not be kept: {error}"));
            }
        }
        slot.done = asked;
        drop(slot);
        inner.moved.notify_all();
    }
}

/// A version encoded, with its position and membership.
struct Encoded {
    applied: Option<LogIdOf<Types>>,
    membership: StoredMembershipOf<Types>,
    state: Vec<u8>,
    bases: Bases,
    stride: u64,
}

/// Encodes the version an order names and lets go of it at once, before
/// anything is written: the keeper holds a version readers were handed only
/// for as long as it takes to encode it.
fn encoded(order: Order) -> Encoded {
    let Order {
        version,
        bases,
        stride,
    } = order;
    let state = version.state.encode_to_vec();
    Encoded {
        applied: version.applied,
        membership: version.membership,
        state,
        bases,
        stride,
    }
}

/// Writes the kept state and moves the replay bases with it, in one
/// transaction: the row is the old state or the new one, never a part of
/// either, and never a state with another position.
fn written(
    connection: &Mutex<Connection>,
    order: Encoded,
    before: &Committed,
) -> io::Result<Committed> {
    let applied = serde_json::to_string(&order.applied).map_err(io)?;
    let membership = serde_json::to_string(&order.membership).map_err(io)?;
    let state = order.state;
    let (mut base, mut next) = match order.bases {
        Bases::Follow => (before.base, before.next),
        Bases::Anew => (None, None),
    };
    let mut connection = connection
        .lock()
        .map_err(|_| io::Error::other("the state's connection was poisoned"))?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(io)?;
    let take = |table: &str| {
        transaction
            .execute(
                &format!(
                    "INSERT INTO {table} (one, applied, membership, state) VALUES (1, ?1, ?2, ?3)
                     ON CONFLICT (one) DO UPDATE SET applied = ?1, membership = ?2, state = ?3"
                ),
                params![applied, membership, state],
            )
            .map_err(io)
    };
    take("kept")?;
    if let Some(index) = order.applied.as_ref().map(|id| id.index) {
        let stride = order.stride;
        match (base, next) {
            (None, _) => {
                take("replay_base")?;
                transaction
                    .execute("DELETE FROM replay_next", [])
                    .map_err(io)?;
                base = Some(index);
                next = None;
            }
            (Some(at), None) if index >= at + stride => {
                take("replay_next")?;
                next = Some(index);
            }
            (Some(_), Some(at)) if index >= at + stride => {
                transaction
                    .execute(
                        "INSERT INTO replay_base (one, applied, membership, state)
                         SELECT 1, applied, membership, state FROM replay_next WHERE one = 1
                         ON CONFLICT (one) DO UPDATE SET applied = excluded.applied,
                             membership = excluded.membership, state = excluded.state",
                        [],
                    )
                    .map_err(io)?;
                take("replay_next")?;
                base = Some(at);
                next = Some(index);
            }
            _ => {}
        }
    }
    transaction.commit().map_err(io)?;
    Ok(Committed {
        on_disk: order.applied,
        base,
        next,
        bytes: state.len(),
    })
}
