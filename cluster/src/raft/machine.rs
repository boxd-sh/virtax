use std::io;
use std::path::Path;
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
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

mod keeper;

#[derive(Debug, Clone, Default)]
pub struct Current {
    pub at: Position,
    pub state: Arc<State>,
}

pub struct Shared {
    current: watch::Sender<Current>,
    /// What holds this node up, when its build cannot apply what the cluster
    /// agreed: it applies nothing from there on.
    held: watch::Sender<Option<String>>,
    agreed: broadcast::Sender<Agreed>,
    /// Whether the state machine has stopped, its state kept.
    stopped: watch::Sender<bool>,
    /// What each node's newest stamped reports came to, as this node applied
    /// them: beside the state, for the answers to reports sent again.
    told: crate::told::Told,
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
            told: crate::told::Told::default(),
            held: watch::Sender::new(None),
        }
    }

    pub fn current(&self) -> Current {
        self.current.borrow().clone()
    }

    /// Hands readers `state` as agreed at `at`, as the machine does, for tests.
    #[cfg(test)]
    pub(crate) fn hand(&self, at: u64, state: State) {
        self.current.send_replace(Current {
            at: Position(at),
            state: Arc::new(state),
        });
    }

    pub fn watch(&self) -> watch::Receiver<Current> {
        self.current.subscribe()
    }

    pub fn agreed(&self) -> broadcast::Receiver<Agreed> {
        self.agreed.subscribe()
    }

    /// What holds this node up, in plain words, while its build cannot apply
    /// what the cluster agreed; none while nothing does.
    pub fn held(&self) -> Option<String> {
        self.held.borrow().clone()
    }

    /// What each node's newest stamped reports came to, as this node applied
    /// them.
    pub fn told(&self) -> &crate::told::Told {
        &self.told
    }

    /// Follows what holds this node up.
    pub fn watch_held(&self) -> watch::Receiver<Option<String>> {
        self.held.subscribe()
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
/// How far the state kept on disk may fall behind what is applied, in
/// entries, before the node says so loudly.
const KEEP_BEHIND_AT_MOST: u64 = 5_000;
/// How many entries apart the replay bases are taken. The first keep takes
/// the base; a kept state this far past the base becomes the next base, and
/// one this far past the next base moves the next base to the base and
/// becomes the next base itself. So from the second move on the log always
/// holds this many to twice as many entries after the base, for a replay of
/// the node's own changes by another build.
const REPLAY_STRIDE: u64 = 20_000;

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
    /// Writes the versions readers were handed to disk, off the apply task.
    keeper: keeper::Keeper,
    /// The position and membership of the version readers hold now.
    published: (Option<LogIdOf<Types>>, StoredMembershipOf<Types>),
    /// The position of the version last handed to the keeper.
    handed: Option<LogIdOf<Types>>,
    /// Whether the state on disk is far behind what is applied, said once
    /// until it is not.
    far_behind: bool,
    since_kept: usize,
    keep_after_entries: usize,
    kept_when: Instant,
    /// Where the keeper tells the log how far it may be purged, for tests.
    #[cfg(test)]
    kept_at: Arc<AtomicU64>,
    /// Tells the log and the network the rules of the state as applied.
    rules: Arc<std::sync::atomic::AtomicU32>,
    /// How far the log is on disk: an entry is applied only once it is.
    flushed: watch::Receiver<u64>,
    dropper: Dropper,
    /// The rules this node's build can apply.
    applies: crate::proto::Applies,
    /// Why this node applies nothing more, from the entry its build could
    /// not apply on.
    held: Option<String>,
    /// A snapshot of the leader's state this node's build could not follow,
    /// kept on disk as it came and told as applied, so that the log purged up
    /// to it is never missed: a build that can installs it when it opens.
    set_aside: Option<(SnapshotMetaOf<Types>, Vec<u8>)>,
    /// Where the replay base, an older kept state, stands on disk as last
    /// committed: the log is purged no further than it, so that every entry
    /// after it is still there.
    base: Option<u64>,
    /// Where the next replay base stands on disk as last committed, a kept
    /// state taken a stride after the base, which becomes the base a stride
    /// later.
    next: Option<u64>,
    replay_stride: u64,
    /// What the state as applied lacks: readers are handed the state itself
    /// when a batch is applied, and the copy they held before comes back to be
    /// brought up to date after the batch is answered.
    behind: bool,
    /// Copies readers were handed before, each with the position it shows,
    /// oldest first, at most [`SPARES`]: one no reader holds any longer is
    /// brought up to date to be the state as applied again.
    spares: Vec<(u64, Arc<State>)>,
    /// The batches applied after the oldest spare, each with the position it
    /// ended at, oldest first.
    batches: std::collections::VecDeque<(u64, Vec<(Change, apply::Collected)>)>,
    /// The changes applied since readers were last handed the state, the
    /// batch [`Machine::hand_over`] hands over next: kept across an apply
    /// that ended on an error, so that no change applied is ever left out of
    /// the batches a spare is brought up by.
    unpublished: Vec<(Change, apply::Collected)>,
    /// How large the state was encoded when it was last kept, for
    /// [`compares`].
    kept_bytes: usize,
    /// When a copy brought up to date was last compared with what readers
    /// have.
    compared: Option<Instant>,
    /// Whether spares are still brought up to date: never again on this node
    /// once one came out different, until it is started again.
    bringing_up: bool,
    /// How many copies were brought up to date.
    brought_up: u64,
    /// How many times the state was copied whole.
    copied: u64,
}

/// A state under this many bytes encoded has every copy brought up to date
/// compared with what readers have, in a release build too.
const COMPARE_ALWAYS_UNDER: usize = 1 << 20;
/// How often a copy brought up to date is compared at least, over that size.
const COMPARE_EVERY: Duration = Duration::from_secs(1);

/// Whether a copy brought up to date is compared with what readers have:
/// always in a debug build; in a release build while the state as last kept
/// is smaller than [`COMPARE_ALWAYS_UNDER`], and otherwise when the last
/// compare is [`COMPARE_EVERY`] old, or there was none. A wrong copy that is
/// not compared would become the node's state for good, and every later copy
/// would come from it.
fn compares(debug: bool, kept_bytes: usize, since_compared: Option<Duration>) -> bool {
    debug
        || kept_bytes < COMPARE_ALWAYS_UNDER
        || since_compared.is_none_or(|since| since >= COMPARE_EVERY)
}

/// How many copies readers were handed the machine keeps to bring up to date:
/// readers that hold the copy before the newest (as control's events do, to
/// compare it with the next) leave the one before that free.
const SPARES: usize = 3;

/// Whether a build that applies `applies` can work on a state at `rules`.
fn can_follow(applies: crate::proto::Applies, rules: u32) -> Result<(), String> {
    if applies.from <= rules && rules <= applies.to {
        return Ok(());
    }
    Err(format!(
        "the cluster applies changes by rules {rules}, and this node's build applies rules {} to {}: it applies nothing more until it is given a build that can",
        applies.from, applies.to
    ))
}

/// Why this node's build cannot apply `entry`: it is of a kind the build does
/// not know, or it raises the rules past what the build applies. A part of a
/// change the build does not know cannot be seen; it is never proposed
/// before the rules that know it are agreed.
fn unappliable(applies: crate::proto::Applies, entry: &EntryOf<Types>) -> Option<String> {
    let EntryPayload::Normal(proposal) = &entry.payload else {
        return None;
    };
    let Ok(change) = Change::decode(proposal.change.as_slice()) else {
        return None;
    };
    match change.change {
        None if !proposal.change.is_empty() => Some(String::from(
            "the cluster sent this node a change of a kind its build does not know: it applies nothing more until it is given a build that can",
        )),
        Some(crate::proto::change::Change::RaiseRules(raise)) => {
            can_follow(applies, raise.to).err()
        }
        _ => None,
    }
}

/// Applies one entry to `kept`: what it came to and, for a change, how it
/// is told as agreed.
fn applied_one(
    kept: &mut Kept,
    told: &crate::told::Told,
    entry: EntryOf<Types>,
) -> io::Result<(Option<apply::Outcome>, Option<Agreed>)> {
    applied_one_noting(kept, told, entry).map(|(outcome, agreed, _)| (outcome, agreed))
}

/// Applies one entry as [`applied_one`] does, and says whether the
/// collection that ended its change changed anything.
fn applied_one_noting(
    kept: &mut Kept,
    told: &crate::told::Told,
    entry: EntryOf<Types>,
) -> io::Result<(Option<apply::Outcome>, Option<Agreed>, apply::Collected)> {
    let at = entry.log_id.index;
    let applied = match entry.payload {
        EntryPayload::Blank => (None, None, apply::Collected::Nothing),
        EntryPayload::Membership(membership) => {
            kept.membership = StoredMembershipOf::<Types>::new(Some(entry.log_id), membership);
            (None, None, apply::Collected::Nothing)
        }
        EntryPayload::Normal(proposal) => {
            let change = Change::decode(proposal.change.as_slice()).map_err(io)?;
            let repeats = crate::told::repeats(&kept.state, &change);
            let (outcome, collected) = apply::apply_noting(&mut kept.state, change.clone());
            (
                Some(told.answered(&change, &repeats, outcome)),
                Some(Agreed {
                    change,
                    at: Position(at),
                    trace: proposal.trace.map(Into::into),
                }),
                collected,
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
        Self::open_applying(at, log, crate::APPLIES).await
    }

    /// `open`, for a build that applies `applies`: it applies nothing from an
    /// entry it cannot apply on, and says why.
    pub(crate) async fn open_applying(
        at: &Path,
        log: &mut Log,
        applies: crate::proto::Applies,
    ) -> io::Result<Self> {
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
                 );
                 CREATE TABLE IF NOT EXISTS replay_base (
                     one INTEGER PRIMARY KEY CHECK (one = 1),
                     applied TEXT NOT NULL,
                     membership TEXT NOT NULL,
                     state BLOB NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS replay_next (
                     one INTEGER PRIMARY KEY CHECK (one = 1),
                     applied TEXT NOT NULL,
                     membership TEXT NOT NULL,
                     state BLOB NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS set_aside (
                     one INTEGER PRIMARY KEY CHECK (one = 1),
                     meta TEXT NOT NULL,
                     snapshot BLOB NOT NULL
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
        let aside = connection
            .query_row("SELECT meta, snapshot FROM set_aside", [], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
            })
            .optional()
            .map_err(io)?;
        let mut set_aside = None;
        let mut installed_aside = false;
        if let Some((meta, snapshot)) = aside {
            let meta: SnapshotMetaOf<Types> = serde_json::from_str(&meta).map_err(io)?;
            let state = State::decode(snapshot.as_slice()).map_err(io)?;
            if can_follow(applies, crate::rules_of(&state)).is_ok() {
                kept = Kept {
                    applied: meta.last_log_id,
                    membership: meta.last_membership.clone(),
                    state,
                };
                installed_aside = true;
            } else {
                set_aside = Some((meta, snapshot));
            }
        }
        let on_disk = kept.applied;
        let purged = {
            use openraft::storage::RaftLogStorage;
            log.get_log_state()
                .await?
                .last_purged_log_id
                .map(|id| id.index)
        };
        let at = |table: &str| -> io::Result<Option<u64>> {
            Ok(connection
                .query_row(&format!("SELECT applied FROM {table}"), [], |row| {
                    row.get::<_, String>(0)
                })
                .optional()
                .map_err(io)?
                .and_then(|applied| serde_json::from_str::<Option<LogIdOf<Types>>>(&applied).ok())
                .flatten()
                .map(|id| id.index)
                .filter(|base| purged.is_none_or(|purged| purged <= *base))
                .filter(|base| on_disk.is_some_and(|kept| *base <= kept.index)))
        };
        let base = at("replay_base")?;
        let next = at("replay_next")?.filter(|next| base.is_some_and(|base| base < *next));
        let committed = log.read_committed().await?;
        let told = crate::told::Told::default();
        let mut replayed = 0;
        let mut held = match &set_aside {
            Some((_, snapshot)) => State::decode(snapshot.as_slice())
                .ok()
                .and_then(|state| can_follow(applies, crate::rules_of(&state)).err()),
            None => None,
        }
        .or_else(|| can_follow(applies, crate::rules_of(&kept.state)).err());
        if held.is_none()
            && let Some(committed) = committed
            && kept
                .applied
                .as_ref()
                .is_none_or(|applied| applied.index < committed.index)
        {
            let from = kept.applied.as_ref().map_or(0, |applied| applied.index + 1);
            for entry in log.try_get_log_entries(from..=committed.index).await? {
                if let Some(why) = unappliable(applies, &entry) {
                    held = Some(why);
                    break;
                }
                applied_one(&mut kept, &told, entry)?;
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
        let rules = log.rules();
        rules.store(crate::rules_of(&kept.state), Ordering::Release);
        let connection = Arc::new(Mutex::new(connection));
        let keeper = keeper::Keeper::start(
            Arc::clone(&connection),
            Arc::clone(&kept_at),
            keeper::Committed {
                on_disk,
                base,
                next,
                bytes: 0,
            },
        )?;
        let published = (kept.applied, kept.membership.clone());
        let mut machine = Self {
            connection,
            keeper,
            published,
            handed: on_disk,
            far_behind: false,
            kept,
            shared: Arc::new(Shared {
                current,
                agreed,
                stopped: watch::Sender::new(false),
                held: watch::Sender::new(held.clone()),
                told,
            }),
            since_kept: 0,
            keep_after_entries: KEEP_AFTER_ENTRIES,
            kept_when: Instant::now(),
            #[cfg(test)]
            kept_at,
            rules,
            flushed: log.flushed(),
            dropper: Dropper::start(),
            applies,
            held,
            set_aside,
            base,
            next,
            replay_stride: REPLAY_STRIDE,
            behind: false,
            spares: Vec::new(),
            batches: std::collections::VecDeque::new(),
            unpublished: Vec::new(),
            kept_bytes: 0,
            compared: None,
            bringing_up: true,
            brought_up: 0,
            copied: 0,
        };
        machine.keeper.publish(machine.version());
        if let Some(why) = &machine.held {
            tracing::error!(at = ?machine.kept.applied, "this node is held up: {why}");
        }
        if replayed > 0 || installed_aside {
            machine.keep()?;
        }
        if installed_aside {
            machine.forget_aside()?;
            tracing::info!(at = ?machine.kept.applied, "the snapshot this node had set aside is installed: its build can follow it");
        }
        Ok(machine)
    }

    pub fn shared(&self) -> Arc<Shared> {
        Arc::clone(&self.shared)
    }

    /// The version readers hold now, which is the state as applied at the
    /// position published with it.
    fn version(&self) -> keeper::Version {
        keeper::Version {
            applied: self.published.0,
            membership: self.published.1.clone(),
            state: Arc::clone(&self.shared.current.borrow().state),
        }
    }

    /// Asks the keeper to keep the version readers hold, without waiting for
    /// it. A state on disk [`KEEP_BEHIND_AT_MOST`] entries behind what is
    /// applied is said loudly, and applying still never waits: the log is
    /// purged no further than what is kept, so a slow disk only lengthens
    /// what a node stopped then replays.
    fn hand_keep(&mut self, bases: keeper::Bases) -> io::Result<u64> {
        let committed = self.mirror()?;
        let asked = self.keeper.hand(bases, self.replay_stride);
        self.handed = self.published.0;
        self.since_kept = 0;
        self.kept_when = Instant::now();
        let applied = self.published.0.as_ref().map_or(0, |id| id.index);
        let behind = applied.saturating_sub(committed.index().unwrap_or(0));
        if committed.on_disk.is_some() && behind > KEEP_BEHIND_AT_MOST {
            if !std::mem::replace(&mut self.far_behind, true) {
                tracing::warn!(
                    applied,
                    kept = committed.index(),
                    "the state kept on disk is far behind what is applied: the log is kept from it on, and a node stopped now replays every change since"
                );
            }
        } else if std::mem::take(&mut self.far_behind) {
            tracing::info!(
                applied,
                kept = committed.index(),
                "the state kept on disk follows what is applied again"
            );
        }
        Ok(asked)
    }

    /// Takes what the keeper last committed into the machine's own view of
    /// the disk; an error once a keep failed.
    fn mirror(&mut self) -> io::Result<keeper::Committed> {
        let committed = self.keeper.committed()?;
        self.base = committed.base;
        self.next = committed.next;
        if committed.bytes > 0 {
            self.kept_bytes = committed.bytes;
        }
        Ok(committed)
    }

    /// Keeps the version readers hold on disk and waits until it is: the
    /// position, the membership and the state in one transaction.
    fn keep(&mut self) -> io::Result<()> {
        self.keep_with(keeper::Bases::Follow)
    }

    /// Waits until every version handed to the keeper is on disk, for tests
    /// that read what is kept.
    #[cfg(test)]
    fn settled(&mut self) -> io::Result<()> {
        self.keeper.wait(self.keeper.asked())?;
        self.mirror().map(drop)
    }

    fn keep_with(&mut self, bases: keeper::Bases) -> io::Result<()> {
        let asked = self.hand_keep(bases)?;
        self.keeper.wait(asked)?;
        self.mirror()?;
        Ok(())
    }

    /// Keeps `snapshot` aside on disk, as it came, for a build that can
    /// follow it.
    fn set_snapshot_aside(
        &mut self,
        meta: &SnapshotMetaOf<Types>,
        snapshot: Vec<u8>,
    ) -> io::Result<()> {
        let told = serde_json::to_string(meta).map_err(io)?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("the state's connection was poisoned"))?;
        connection
            .execute(
                "INSERT INTO set_aside (one, meta, snapshot) VALUES (1, ?1, ?2)
                 ON CONFLICT (one) DO UPDATE SET meta = ?1, snapshot = ?2",
                params![told, snapshot],
            )
            .map_err(io)?;
        drop(connection);
        self.set_aside = Some((meta.clone(), snapshot));
        Ok(())
    }

    fn forget_aside(&mut self) -> io::Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("the state's connection was poisoned"))?;
        connection
            .execute("DELETE FROM set_aside", [])
            .map_err(io)?;
        drop(connection);
        self.set_aside = None;
        Ok(())
    }

    /// Whether the version readers hold was never handed to the keeper.
    fn unkept(&self) -> bool {
        self.handed != self.published.0
    }

    /// Hands readers a copy of the state as applied, which replaced it whole:
    /// the copies readers held before show another state and are let go.
    fn publish(&mut self) {
        self.behind = false;
        self.batches.clear();
        self.unpublished.clear();
        for (_, spare) in self.spares.drain(..) {
            self.dropper.hand(spare);
        }
        self.rules
            .store(crate::rules_of(&self.kept.state), Ordering::Release);
        let replaced = self.shared.current.send_replace(Current {
            at: Position(self.kept.applied.as_ref().map_or(0, |id| id.index)),
            state: Arc::new(self.kept.state.clone()),
        });
        self.published = (self.kept.applied, self.kept.membership.clone());
        self.keeper.publish(self.version());
        self.dropper.hand(replaced.state);
    }

    /// Hands readers the state as applied itself, after `batch` was applied
    /// to it, and keeps the copy they had before as a spare.
    ///
    /// The machine has no state of its own until [`Machine::ready`] makes it
    /// again once the batch is answered: from the newest spare no reader holds
    /// any longer, given the batches it lacks, or else as a copy of what
    /// readers have. The machine takes no next batch before it returns from
    /// applying this one, and it makes its state ready before then, so a next
    /// batch that arrives meanwhile waits for it: the second apply never
    /// interleaves with the next batch. It does start only after the tasks
    /// the answers woke have had their turn: a caller's task woken from the
    /// machine's own thread runs on that thread, and would otherwise wait
    /// for the second apply before it saw its answer.
    fn hand_over(&mut self) {
        let batch = std::mem::take(&mut self.unpublished);
        let at = self.kept.applied.as_ref().map_or(0, |id| id.index);
        self.rules
            .store(crate::rules_of(&self.kept.state), Ordering::Release);
        let state = Arc::new(std::mem::take(&mut self.kept.state));
        let replaced = self.shared.current.send_replace(Current {
            at: Position(at),
            state,
        });
        self.published = (self.kept.applied, self.kept.membership.clone());
        self.keeper.publish(self.version());
        self.spares.push((replaced.at.0, replaced.state));
        if self.spares.len() > SPARES {
            let (_, oldest) = self.spares.remove(0);
            self.dropper.hand(oldest);
        }
        self.batches.push_back((at, batch));
        let oldest = self.spares.first().map_or(at, |(from, _)| *from);
        while self
            .batches
            .front()
            .is_some_and(|(ended, _)| *ended <= oldest)
        {
            self.batches.pop_front();
        }
        self.behind = true;
    }

    /// Makes the state as applied again, as [`Machine::hand_over`] says. A
    /// spare is brought up to date by applying the batches it lacks again,
    /// with [`apply::apply_again`] alone and without a word, which runs a
    /// change's collection only where it changed something the first time.
    /// That function changes nothing but the state it is handed (the record
    /// of told reports, the agreed changes sent to watchers and the answers
    /// are made once, by the first apply), and depends on nothing but the
    /// change, the state and the rules, so the spare ends where the state
    /// did; a batch's notes go with it, and a snapshot installed drops both
    /// with the spares. One that does not end there,
    /// compared as [`compares`] says, is an error and a counter, and is thrown
    /// away for a copy of what readers have, after which this node copies the
    /// state whole until it is started again; a spare is never handed to readers before it is
    /// brought up to date.
    fn ready(&mut self) {
        if !std::mem::take(&mut self.behind) {
            return;
        }
        let current = Arc::clone(&self.shared.current.borrow().state);
        let free = self
            .spares
            .iter()
            .rposition(|(_, spare)| Arc::strong_count(spare) == 1)
            .filter(|_| self.bringing_up);
        let Some(free) = free else {
            self.copy(&current);
            return;
        };
        let older: Vec<(u64, Arc<State>)> = self.spares.drain(..free).collect();
        for (_, old) in older {
            self.dropper.hand(old);
        }
        let (from, spare) = self.spares.remove(0);
        let Ok(mut state) = Arc::try_unwrap(spare) else {
            self.copy(&current);
            return;
        };
        let lacking: Vec<(Change, apply::Collected)> = self
            .batches
            .iter()
            .filter(|(ended, _)| *ended > from)
            .flat_map(|(_, batch)| batch.iter().cloned())
            .collect();
        tracing::dispatcher::with_default(&crate::quiet::QUIET, || {
            for (change, collected) in lacking {
                apply::apply_again(&mut state, change, collected);
            }
        });
        self.brought_up += 1;
        crate::raft::metrics::copy_brought_up();
        tracing::debug!(
            at = self.kept.applied.as_ref().map(|id| id.index),
            from,
            "a copy of the state is brought up to date"
        );
        let since = self.compared.map(|compared| compared.elapsed());
        if compares(cfg!(debug_assertions), self.kept_bytes, since) {
            self.compared = Some(Instant::now());
            if *current != state {
                tracing::error!(
                    at = self.kept.applied.as_ref().map(|id| id.index),
                    from,
                    "a batch applied again ended elsewhere than the first time: apply is not the same on two runs, so two nodes could disagree too; the copy is thrown away for a copy of what readers have, and this node brings no copy up again until it is started again"
                );
                crate::raft::metrics::copy_differed();
                self.bringing_up = false;
                self.spares.clear();
                self.batches.clear();
                debug_assert!(
                    false,
                    "applying a batch again ends where it did the first time"
                );
                self.dropper.hand(Arc::new(state));
                self.copy(&current);
                return;
            }
        }
        self.kept.state = state;
    }

    /// Makes the state as applied a copy of what readers have.
    fn copy(&mut self, current: &State) {
        self.kept.state = current.clone();
        self.copied += 1;
        crate::raft::metrics::copy_copied();
        tracing::debug!(
            at = self.kept.applied.as_ref().map(|id| id.index),
            "a copy of the state is made from what readers have"
        );
    }

    /// What a snapshot is made of now: the snapshot set aside as it came,
    /// or the version readers hold with its own position and membership,
    /// taken together and encoded only when the snapshot is built.
    fn snapshot_of(&self) -> Builder {
        match &self.set_aside {
            Some((meta, snapshot)) => Builder::Aside(SnapshotOf::<Types, Vec<u8>> {
                meta: meta.clone(),
                snapshot: snapshot.clone(),
            }),
            None => {
                let version = self.version();
                Builder::Of {
                    meta: SnapshotMetaOf::<Types> {
                        last_log_id: version.applied,
                        last_membership: version.membership,
                    },
                    state: version.state,
                }
            }
        }
    }
}

pub enum Builder {
    Aside(SnapshotOf<Types, Vec<u8>>),
    Of {
        meta: SnapshotMetaOf<Types>,
        state: Arc<State>,
    },
}

impl Builder {
    fn built(&self) -> SnapshotOf<Types, Vec<u8>> {
        match self {
            Self::Aside(snapshot) => snapshot.clone(),
            Self::Of { meta, state } => SnapshotOf::<Types, Vec<u8>> {
                meta: meta.clone(),
                snapshot: state.encode_to_vec(),
            },
        }
    }
}

impl RaftSnapshotBuilder<Types> for Builder {
    type SnapshotData = Vec<u8>;

    async fn build_snapshot(&mut self) -> Result<SnapshotOf<Types, Vec<u8>>, io::Error> {
        let builder = match self {
            Self::Aside(snapshot) => Self::Aside(snapshot.clone()),
            Self::Of { meta, state } => Self::Of {
                meta: meta.clone(),
                state: Arc::clone(state),
            },
        };
        tokio::task::spawn_blocking(move || builder.built())
            .await
            .map_err(io)
    }
}

impl RaftStateMachine<Types> for Machine {
    type SnapshotData = Vec<u8>;
    type SnapshotBuilder = Builder;

    async fn applied_state(
        &mut self,
    ) -> Result<(Option<LogIdOf<Types>>, StoredMembershipOf<Types>), io::Error> {
        if let Some((meta, _)) = &self.set_aside {
            return Ok((meta.last_log_id, meta.last_membership.clone()));
        }
        Ok((self.kept.applied, self.kept.membership.clone()))
    }

    async fn apply<Strm>(&mut self, mut entries: Strm) -> Result<(), io::Error>
    where
        Strm: tokio_stream::Stream<Item = Result<EntryResponder<Types>, io::Error>>
            + Unpin
            + openraft::OptionalSend,
    {
        self.mirror()?;
        self.ready();
        let mut answers = Vec::new();
        let mut agreed = Vec::new();
        while let Some(next) = entries.next().await {
            let (entry, responder) = next?;
            let at = entry.log_id.index;
            self.flushed
                .wait_for(|flushed| *flushed > at)
                .await
                .map_err(|_| io::Error::other("the log is closed"))?;
            if self.held.is_none()
                && let Some(why) = unappliable(self.applies, &entry)
            {
                tracing::error!(at, "this node is held up: {why}");
                self.shared.held.send_replace(Some(why.clone()));
                self.held = Some(why);
            }
            if self.held.is_some() {
                if let Some(responder) = responder {
                    answers.push((responder, Applied { at, outcome: None }));
                }
                continue;
            }
            let (outcome, told, collected) =
                applied_one_noting(&mut self.kept, &self.shared.told, entry)?;
            if let Some(told) = &told {
                self.unpublished.push((told.change.clone(), collected));
            }
            agreed.extend(told);
            self.since_kept += 1;
            if let Some(responder) = responder {
                answers.push((responder, Applied { at, outcome }));
            }
        }
        self.hand_over();
        for agreed in agreed {
            let _ = self.shared.agreed.send(agreed);
        }
        for (responder, applied) in answers {
            responder.send(applied);
        }
        tokio::task::yield_now().await;
        self.ready();
        if self.since_kept >= self.keep_after_entries || self.kept_when.elapsed() >= KEEP_AFTER {
            self.hand_keep(keeper::Bases::Follow)?;
        }
        Ok(())
    }

    async fn get_snapshot_builder(&mut self) -> Self::SnapshotBuilder {
        if self.unkept()
            && let Err(error) = self.hand_keep(keeper::Bases::Follow)
        {
            tracing::warn!(%error, "the state could not be kept before a snapshot of it");
        }
        self.snapshot_of()
    }

    async fn install_snapshot(
        &mut self,
        meta: &SnapshotMetaOf<Types>,
        snapshot: Vec<u8>,
    ) -> Result<(), io::Error> {
        let state = State::decode(snapshot.as_slice()).map_err(io)?;
        if let Err(why) = can_follow(self.applies, crate::rules_of(&state)) {
            tracing::error!(at = ?meta.last_log_id, "this node is held up: the snapshot it was sent is set aside for a build that can follow it: {why}");
            self.set_snapshot_aside(meta, snapshot)?;
            self.shared.held.send_replace(Some(why.clone()));
            self.held = Some(why);
            return Ok(());
        }
        if self.set_aside.is_some() {
            self.forget_aside()?;
        }
        self.kept = Kept {
            applied: meta.last_log_id,
            membership: meta.last_membership.clone(),
            state,
        };
        self.behind = false;
        self.publish();
        self.keep_with(keeper::Bases::Anew)?;
        Ok(())
    }

    async fn get_current_snapshot(
        &mut self,
    ) -> Result<Option<SnapshotOf<Types, Vec<u8>>>, io::Error> {
        if self.unkept() {
            self.hand_keep(keeper::Bases::Follow)?;
        }
        Ok(self
            .kept
            .applied
            .is_some()
            .then(|| self.snapshot_of().built()))
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let kept = match self.unkept() {
            true => self.keep(),
            false => self.keeper.wait(self.keeper.asked()).map(drop),
        };
        if let Err(error) = kept {
            tracing::warn!(%error, "the state could not be kept as the node stops");
        }
        self.keeper.stop();
        self.shared.stopped.send_replace(true);
    }
}

#[cfg(test)]
mod answered_tests;

#[cfg(test)]
mod base_tests;

#[cfg(test)]
mod held_tests;

#[cfg(test)]
mod fourth_tests;

#[cfg(test)]
mod replay_tests;

#[cfg(test)]
mod replaced_tests;

#[cfg(test)]
mod copies_tests;

#[cfg(test)]
mod compact_tests;

#[cfg(test)]
mod killed_tests;

#[cfg(test)]
mod held_by_keep_tests;
