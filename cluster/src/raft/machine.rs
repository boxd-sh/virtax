use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use openraft::storage::RaftLogStorage;
use openraft::storage::{EntryResponder, RaftStateMachine};
use openraft::type_config::alias::{
    EntryOf, LogIdOf, SnapshotMetaOf, SnapshotOf, StoredMembershipOf,
};
use openraft::{EntryPayload, RaftLogReader, RaftSnapshotBuilder};
use prost::Message;
use rusqlite::{Connection, OptionalExtension, params};
use tokio::sync::{broadcast, watch};
use tokio_stream::StreamExt;

use super::{Applied, Log, Types, io};
use crate::proto::{Change, State};
use crate::{Agreed, Position, apply};

#[derive(Debug, Clone, Default)]
pub struct Current {
    pub at: Position,
    pub state: Arc<State>,
}

pub struct Shared {
    current: watch::Sender<Current>,
    agreed: broadcast::Sender<Agreed>,
    /// Whether the state machine has stopped, its state kept.
    stopped: watch::Sender<bool>,
}

impl Shared {
    /// A shared state that holds `state` as agreed, for tests that read it.
    #[cfg(test)]
    pub(crate) fn holding(state: State) -> Self {
        Self {
            current: watch::Sender::new(Current {
                at: Position(1),
                state: Arc::new(state),
            }),
            agreed: broadcast::Sender::new(16),
            stopped: watch::Sender::new(false),
        }
    }

    pub fn current(&self) -> Current {
        self.current.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<Current> {
        self.current.subscribe()
    }

    pub fn agreed(&self) -> broadcast::Receiver<Agreed> {
        self.agreed.subscribe()
    }

    /// Waits until the state machine has stopped and kept its state, for at
    /// most `patience`.
    pub async fn stopped(&self, patience: Duration) -> bool {
        let mut stopped = self.stopped.subscribe();
        tokio::time::timeout(patience, stopped.wait_for(|stopped| *stopped))
            .await
            .is_ok_and(|seen| seen.is_ok())
    }
}

struct Kept {
    applied: Option<LogIdOf<Types>>,
    membership: StoredMembershipOf<Types>,
    state: State,
}

/// How many entries a node applies before it keeps its state again, at most.
const KEEP_AFTER_ENTRIES: usize = 500;
/// How long a node goes on applying before it keeps its state again, at most.
const KEEP_AFTER: Duration = Duration::from_secs(1);

/// How many replaced states may wait for the dropper, at most; past that a
/// replaced state is dropped where it is replaced.
const DROPPING_AT_MOST: usize = 2;

struct Dropper(Option<mpsc::SyncSender<Arc<State>>>);

impl Dropper {
    fn start() -> Self {
        let (hand, replaced) = mpsc::sync_channel::<Arc<State>>(DROPPING_AT_MOST);
        let started = std::thread::Builder::new()
            .name(String::from("state-dropper"))
            .spawn(move || replaced.into_iter().for_each(drop));
        match started {
            Ok(_) => Self(Some(hand)),
            Err(error) => {
                tracing::warn!(%error, "replaced states are dropped where they are replaced");
                Self(None)
            }
        }
    }

    fn hand(&self, replaced: Arc<State>) {
        if let Some(hand) = &self.0 {
            let _ = hand.try_send(replaced);
        }
    }
}

pub struct Machine {
    connection: Arc<Mutex<Connection>>,
    /// The state as applied, which is kept on disk only now and then.
    kept: Kept,
    shared: Arc<Shared>,
    /// The position of the state last kept on disk.
    on_disk: Option<LogIdOf<Types>>,
    since_kept: usize,
    keep_after_entries: usize,
    kept_when: Instant,
    /// Tells the log how far it may be purged: one past the position kept.
    kept_at: Arc<AtomicU64>,
    /// How far the log is on disk: an entry is applied only once it is.
    flushed: watch::Receiver<u64>,
    dropper: Dropper,
}

/// Applies one entry to `kept`: what it came to and, for a change, how it
/// is told as agreed.
fn applied_one(
    kept: &mut Kept,
    entry: EntryOf<Types>,
) -> io::Result<(Option<apply::Outcome>, Option<Agreed>)> {
    let at = entry.log_id.index;
    let applied = match entry.payload {
        EntryPayload::Blank => (None, None),
        EntryPayload::Membership(membership) => {
            kept.membership = StoredMembershipOf::<Types>::new(Some(entry.log_id), membership);
            (None, None)
        }
        EntryPayload::Normal(proposal) => {
            let change = Change::decode(proposal.change.as_slice()).map_err(io)?;
            let outcome = apply::apply(&mut kept.state, change.clone());
            (
                Some(outcome),
                Some(Agreed {
                    change,
                    at: Position(at),
                    trace: proposal.trace.map(Into::into),
                }),
            )
        }
    };
    kept.applied = Some(entry.log_id);
    Ok(applied)
}

impl Machine {
    /// Opens the state last kept at `at` and applies to it every committed
    /// entry of `log` after it, before anything follows the state: the state
    /// a node starts with is what it had applied, never an older one.
    pub async fn open(at: &Path, log: &mut Log) -> io::Result<Self> {
        let connection = Connection::open(at).map_err(io)?;
        connection
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 PRAGMA synchronous = FULL;
                 CREATE TABLE IF NOT EXISTS kept (
                     one INTEGER PRIMARY KEY CHECK (one = 1),
                     applied TEXT NOT NULL,
                     membership TEXT NOT NULL,
                     state BLOB NOT NULL
                 );",
            )
            .map_err(io)?;
        let row = connection
            .query_row("SELECT applied, membership, state FROM kept", [], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            })
            .optional()
            .map_err(io)?;
        let mut kept = match row {
            Some((applied, membership, state)) => Kept {
                applied: serde_json::from_str(&applied).map_err(io)?,
                membership: serde_json::from_str(&membership).map_err(io)?,
                state: State::decode(state.as_slice()).map_err(io)?,
            },
            None => Kept {
                applied: None,
                membership: StoredMembershipOf::<Types>::default(),
                state: State::default(),
            },
        };
        let on_disk = kept.applied;
        let committed = log.read_committed().await?;
        let mut replayed = 0;
        if let Some(committed) = committed
            && kept
                .applied
                .as_ref()
                .is_none_or(|applied| applied.index < committed.index)
        {
            let from = kept.applied.as_ref().map_or(0, |applied| applied.index + 1);
            for entry in log.try_get_log_entries(from..=committed.index).await? {
                applied_one(&mut kept, entry)?;
                replayed += 1;
            }
            tracing::info!(
                from,
                to = kept.applied.as_ref().map(|applied| applied.index),
                replayed,
                "the state is brought from where it was kept to what was applied"
            );
        }
        let (current, _) = watch::channel(Current {
            at: Position(kept.applied.as_ref().map_or(0, |id| id.index)),
            state: Arc::new(kept.state.clone()),
        });
        let (agreed, _) = broadcast::channel(4096);
        let kept_at = log.kept();
        kept_at.store(
            on_disk.as_ref().map_or(0, |id| id.index + 1),
            Ordering::Release,
        );
        let mut machine = Self {
            connection: Arc::new(Mutex::new(connection)),
            kept,
            shared: Arc::new(Shared {
                current,
                agreed,
                stopped: watch::Sender::new(false),
            }),
            on_disk,
            since_kept: 0,
            keep_after_entries: KEEP_AFTER_ENTRIES,
            kept_when: Instant::now(),
            kept_at,
            flushed: log.flushed(),
            dropper: Dropper::start(),
        };
        if replayed > 0 {
            machine.keep()?;
        }
        Ok(machine)
    }

    pub fn shared(&self) -> Arc<Shared> {
        Arc::clone(&self.shared)
    }

    /// Keeps the state on disk, as one statement: the row is the old state or
    /// the new one, never a part of either.
    fn keep(&mut self) -> io::Result<()> {
        let applied = serde_json::to_string(&self.kept.applied).map_err(io)?;
        let membership = serde_json::to_string(&self.kept.membership).map_err(io)?;
        let state = self.kept.state.encode_to_vec();
        let connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("the state's connection was poisoned"))?;
        connection
            .execute(
                "INSERT INTO kept (one, applied, membership, state) VALUES (1, ?1, ?2, ?3)
                 ON CONFLICT (one) DO UPDATE SET applied = ?1, membership = ?2, state = ?3",
                params![applied, membership, state],
            )
            .map_err(io)?;
        drop(connection);
        self.on_disk = self.kept.applied;
        self.kept_at.store(
            self.on_disk.as_ref().map_or(0, |id| id.index + 1),
            Ordering::Release,
        );
        self.since_kept = 0;
        self.kept_when = Instant::now();
        Ok(())
    }

    fn unkept(&self) -> bool {
        self.on_disk != self.kept.applied
    }

    fn publish(&self) {
        let replaced = self.shared.current.send_replace(Current {
            at: Position(self.kept.applied.as_ref().map_or(0, |id| id.index)),
            state: Arc::new(self.kept.state.clone()),
        });
        self.dropper.hand(replaced.state);
    }

    fn snapshot(&self) -> SnapshotOf<Types, Vec<u8>> {
        SnapshotOf::<Types, Vec<u8>> {
            meta: SnapshotMetaOf::<Types> {
                last_log_id: self.kept.applied,
                last_membership: self.kept.membership.clone(),
            },
            snapshot: self.kept.state.encode_to_vec(),
        }
    }
}

pub struct Builder(SnapshotOf<Types, Vec<u8>>);

impl RaftSnapshotBuilder<Types> for Builder {
    type SnapshotData = Vec<u8>;

    async fn build_snapshot(&mut self) -> Result<SnapshotOf<Types, Vec<u8>>, io::Error> {
        Ok(self.0.clone())
    }
}

impl RaftStateMachine<Types> for Machine {
    type SnapshotData = Vec<u8>;
    type SnapshotBuilder = Builder;

    async fn applied_state(
        &mut self,
    ) -> Result<(Option<LogIdOf<Types>>, StoredMembershipOf<Types>), io::Error> {
        Ok((self.kept.applied, self.kept.membership.clone()))
    }

    async fn apply<Strm>(&mut self, mut entries: Strm) -> Result<(), io::Error>
    where
        Strm: tokio_stream::Stream<Item = Result<EntryResponder<Types>, io::Error>>
            + Unpin
            + openraft::OptionalSend,
    {
        let mut answers = Vec::new();
        let mut agreed = Vec::new();
        while let Some(next) = entries.next().await {
            let (entry, responder) = next?;
            let at = entry.log_id.index;
            self.flushed
                .wait_for(|flushed| *flushed > at)
                .await
                .map_err(|_| io::Error::other("the log is closed"))?;
            let (outcome, told) = applied_one(&mut self.kept, entry)?;
            agreed.extend(told);
            self.since_kept += 1;
            if let Some(responder) = responder {
                answers.push((responder, Applied { at, outcome }));
            }
        }
        if self.since_kept >= self.keep_after_entries || self.kept_when.elapsed() >= KEEP_AFTER {
            self.keep()?;
        }
        self.publish();
        for agreed in agreed {
            let _ = self.shared.agreed.send(agreed);
        }
        for (responder, applied) in answers {
            responder.send(applied);
        }
        Ok(())
    }

    async fn get_snapshot_builder(&mut self) -> Self::SnapshotBuilder {
        if self.unkept()
            && let Err(error) = self.keep()
        {
            tracing::warn!(%error, "the state could not be kept before a snapshot of it");
        }
        Builder(self.snapshot())
    }

    async fn install_snapshot(
        &mut self,
        meta: &SnapshotMetaOf<Types>,
        snapshot: Vec<u8>,
    ) -> Result<(), io::Error> {
        self.kept = Kept {
            applied: meta.last_log_id,
            membership: meta.last_membership.clone(),
            state: State::decode(snapshot.as_slice()).map_err(io)?,
        };
        self.keep()?;
        self.publish();
        Ok(())
    }

    async fn get_current_snapshot(
        &mut self,
    ) -> Result<Option<SnapshotOf<Types, Vec<u8>>>, io::Error> {
        if self.unkept() {
            self.keep()?;
        }
        Ok(self.kept.applied.is_some().then(|| self.snapshot()))
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        if self.unkept()
            && let Err(error) = self.keep()
        {
            tracing::warn!(%error, "the state could not be kept as the node stops");
        }
        self.shared.stopped.send_replace(true);
    }
}

#[cfg(test)]
mod replay_tests;

#[cfg(test)]
mod replaced_tests;
