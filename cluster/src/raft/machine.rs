use std::io;
use std::path::{Path, PathBuf};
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
use tokio::sync::watch;
use tokio_stream::StreamExt;

use super::{Applied, Log, Types, io};
use crate::proto::Change;
use crate::state::{Keeper, KeptAt, State, Touched};
use crate::{Agreed, Position, apply};

mod keeping;

/// A snapshot of the state, as openraft hands it between the machine and
/// the network: what a sender sends and a receiver installs.
#[derive(Debug, Clone)]
pub enum Snapshot {
    /// The whole state's bytes: what a node at rules below 5 sends and
    /// receives, and what a node sets aside.
    Whole(Vec<u8>),
    /// A version of the state as applied, which never changes: what a node
    /// at rules 5 or higher sends row by row.
    Version(Arc<State>),
    /// A store written from a state sent row by row, at this path, whole
    /// and checked: what the receiver installs.
    Received(PathBuf),
}

impl From<Vec<u8>> for Snapshot {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Whole(bytes)
    }
}

/// Where a node writes a state sent to it row by row, beside the store it
/// keeps its state in: `keep` is the directory the node keeps in.
pub(crate) fn receiving_place(keep: &Path) -> PathBuf {
    store_place(&keep.join("state.sqlite")).with_extension("receiving")
}

#[derive(Debug, Clone, Default)]
pub struct Current {
    pub at: Position,
    pub state: Arc<State>,
    /// Which copy this is, and what the changes since the copies handed
    /// before touched.
    pub lineage: crate::lineage::Lineage,
}

pub struct Shared {
    current: watch::Sender<Current>,
    /// What holds this node up, when its build cannot apply what the cluster
    /// agreed: it applies nothing from there on.
    held: watch::Sender<Option<String>>,
    agreed: crate::agreed::Sender,
    /// Whether the state machine has stopped, its state kept.
    stopped: watch::Sender<bool>,
    /// Why this node cannot keep its state, while it cannot: it says so, and
    /// goes on applying.
    unkept: watch::Sender<Option<String>>,
    /// What each node's newest stamped reports came to, as this node applied
    /// them: beside the state, for the answers to reports sent again.
    told: crate::told::Told,
    /// How many snapshots this node has installed since it started: each
    /// replaces the state whole, and the changes it covers are not announced.
    installed: std::sync::atomic::AtomicU64,
}

impl Shared {
    /// A shared state that holds `state` as agreed, for tests that read it.
    #[cfg(test)]
    pub(crate) fn holding(state: impl Into<State>) -> Self {
        Self {
            current: watch::Sender::new(Current {
                at: Position(1),
                state: Arc::new(state.into()),
                lineage: crate::lineage::Lineage::alone(),
            }),
            agreed: crate::agreed::Sender::new(),
            stopped: watch::Sender::new(false),
            unkept: watch::Sender::new(None),
            told: crate::told::Told::default(),
            held: watch::Sender::new(None),
            installed: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub fn current(&self) -> Current {
        self.current.borrow().clone()
    }

    /// How many snapshots this node has installed since it started.
    pub fn installed(&self) -> u64 {
        self.installed.load(Ordering::Acquire)
    }

    /// Hands readers `state` as agreed at `at`, as the machine does, for tests.
    #[cfg(test)]
    pub(crate) fn hand(&self, at: u64, state: impl Into<State>) {
        self.current.send_replace(Current {
            at: Position(at),
            state: Arc::new(state.into()),
            lineage: crate::lineage::Lineage::alone(),
        });
    }

    pub fn watch(&self) -> watch::Receiver<Current> {
        self.current.subscribe()
    }

    pub fn agreed(&self) -> crate::agreed::Receiver {
        self.agreed.subscribe()
    }

    /// What holds this node up, in plain words, while its build cannot apply
    /// what the cluster agreed; none while nothing does.
    pub fn held(&self) -> Option<String> {
        self.held.borrow().clone()
    }

    /// Why this node cannot keep its state, in plain words; none while it
    /// keeps it. Nothing waits for it.
    pub fn unkept(&self) -> Option<String> {
        self.unkept.borrow().clone()
    }

    /// Says `why` what is applied is not kept, or that it is kept again,
    /// when that changed.
    pub(super) fn say_unkept(&self, why: Option<String>) {
        let words = why.map(|why| format!("this node cannot keep its state: {why}"));
        if *self.unkept.borrow() == words {
            return;
        }
        match &words {
            Some(words) => {
                tracing::error!(
                    "{words}; it goes on applying, and its log is kept from its last keep"
                );
            }
            None => tracing::info!("this node keeps its state again"),
        }
        self.unkept.send_replace(words);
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
    /// Boxed, so that the machine that holds it, moved by value through
    /// the futures that start raft, stays small.
    state: Box<State>,
    /// What the changes applied since the state was last kept touched, laid
    /// over one another: what the next keep into the store writes.
    touched: Touched,
}

impl Kept {
    /// The state `state` at `applied`, taken in whole: its next keep into
    /// the store writes every row.
    fn whole(
        applied: Option<LogIdOf<Types>>,
        membership: StoredMembershipOf<Types>,
        mut state: State,
    ) -> Self {
        let touched = state.take_touched();
        Self {
            applied,
            membership,
            state: Box::new(state),
            touched,
        }
    }
}

/// Where a node keeps its state row by row from the rules where every kind
/// stands in the order of its keys: beside the database it keeps it whole
/// in before then.
pub(super) fn store_place(at: &Path) -> PathBuf {
    at.with_extension("rows")
}

/// How many entries a node applies before it keeps its state again, at most.
const KEEP_AFTER_ENTRIES: usize = 500;

/// How long after a keep of the state whole failed it is tried first again,
/// doubled after each that fails, up to [`WHOLE_AGAIN_MOST`].
const WHOLE_AGAIN_FIRST: Duration = Duration::from_millis(250);
const WHOLE_AGAIN_MOST: Duration = Duration::from_secs(10);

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
    /// Where the state is kept row by row from the rules where every kind
    /// stands in the order of its keys.
    store_at: PathBuf,
    /// The store, once the first keep at those rules has filled it: from
    /// then on the state is kept there alone.
    store: Option<Keeper>,
    /// Whether the next keep puts a store filled anew in place of the one
    /// there, as after a snapshot installed or once a keeper's thread has
    /// ended: never one write of it all. While it is due, nothing is handed
    /// to a keeper.
    store_anew: bool,
    /// When a keep of the state whole that failed is tried again, and the
    /// back-off it was given.
    whole_again: Option<(std::time::Instant, Duration)>,
    /// The state as applied, which is kept on disk only now and then: held
    /// apart, so that the futures that carry the machine stay small.
    kept: Box<Kept>,
    shared: Arc<Shared>,
    /// The position of the state last kept on disk.
    on_disk: Option<LogIdOf<Types>>,
    since_kept: usize,
    keep_after_entries: usize,
    kept_when: Instant,
    /// Tells the log how far it may be purged: one past the position kept.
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
    /// Where the replay base, an older kept state, stands: the log is purged
    /// no further than it, so that every entry after it is still there.
    base: Option<u64>,
    /// Where the next replay base stands, a kept state taken a stride after
    /// the base, which becomes the base a stride later.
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
    /// What each change of [`Machine::unpublished`] touched, in order.
    touched: Vec<crate::state::Touched>,
    /// The lineage of the copies readers are handed.
    following: crate::lineage::Following,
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
    /// The keeper of the store, once the store is filled: from then on the
    /// state is kept there on the keeper's thread, off the apply step.
    keeping: Option<keeping::Keeping>,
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

/// How far the log may be purged: one past the replay base when there is one,
/// else one past the kept state.
fn purge_bound(kept: Option<&LogIdOf<Types>>, base: Option<u64>) -> u64 {
    let kept = kept.map_or(0, |id| id.index + 1);
    base.map_or(kept, |base| (base + 1).min(kept))
}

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
    applied_one_noting(kept, told, entry).map(|(outcome, agreed, _, _)| (outcome, agreed))
}

/// Applies one entry as [`applied_one`] does, and says whether the
/// collection that ended its change changed anything.
fn applied_one_noting(
    kept: &mut Kept,
    told: &crate::told::Told,
    entry: EntryOf<Types>,
) -> io::Result<(
    Option<apply::Outcome>,
    Option<Agreed>,
    apply::Collected,
    crate::state::Touched,
)> {
    let at = entry.log_id.index;
    let applied = match entry.payload {
        EntryPayload::Blank => (
            None,
            None,
            apply::Collected::Nothing,
            crate::state::Touched::default(),
        ),
        EntryPayload::Membership(membership) => {
            kept.membership = StoredMembershipOf::<Types>::new(Some(entry.log_id), membership);
            (
                None,
                None,
                apply::Collected::Nothing,
                crate::state::Touched::default(),
            )
        }
        EntryPayload::Normal(proposal) => {
            let change = Change::decode(proposal.change.as_slice()).map_err(io)?;
            let repeats = crate::told::repeats(&kept.state, &change);
            let apply::Noted {
                outcome,
                collected,
                touched,
            } = apply::apply_noting(&mut kept.state, change.clone());
            kept.touched.then(touched.clone());
            (
                Some(told.answered(&change, &repeats, outcome)),
                Some(Agreed {
                    change,
                    at: Position(at),
                    trace: proposal.trace.map(Into::into),
                }),
                collected,
                touched,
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
            Some((applied, membership, state)) => Kept::whole(
                serde_json::from_str(&applied).map_err(io)?,
                serde_json::from_str(&membership).map_err(io)?,
                State::decode(&state).map_err(|unread| {
                    io::Error::other(format!(
                        "the kept state cannot be read: {unread}; it is not opened, and a person must look at it"
                    ))
                })?,
            ),
            None => Kept::whole(
                None,
                StoredMembershipOf::<Types>::default(),
                State::default(),
            ),
        };
        let store_at = store_place(at);
        let mut store = None;
        Keeper::recovered(&store_at)?;
        if crate::raft::made::finished(&store_at)? {
            let keeper = Keeper::open(&store_at)?;
            match keeper.read() {
                Ok(Some((position, mut state))) => {
                    state.take_touched();
                    kept = Kept {
                        applied: position.applied,
                        membership: position.membership,
                        state: Box::new(state),
                        touched: Touched::default(),
                    };
                    store = Some(keeper);
                }
                Ok(None) => store = None,
                Err(unreadable) => {
                    return Err(io::Error::other(format!(
                        "the state kept at {} cannot be read: {unreadable}; it is not opened, and a person must look at it",
                        store_at.display()
                    )));
                }
            }
        }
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
            let state = State::decode(&snapshot);
            if let Ok(state) = state
                && can_follow(applies, crate::rules_of(&state)).is_ok()
            {
                kept = Kept::whole(meta.last_log_id, meta.last_membership.clone(), state);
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
        let (base, next) = match store {
            Some(_) => (None, None),
            None => {
                let base = at("replay_base")?;
                (
                    base,
                    at("replay_next")?.filter(|next| base.is_some_and(|base| base < *next)),
                )
            }
        };
        let committed = log.read_committed().await?;
        let told = crate::told::Told::default();
        let mut replayed = 0;
        let mut held = match &set_aside {
            Some((_, snapshot)) => match State::decode(snapshot) {
                Ok(state) => can_follow(applies, crate::rules_of(&state)).err(),
                Err(unread) => Some(format!("the snapshot: {unread}")),
            },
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
        let following = crate::lineage::Following::default();
        let (current, _) = watch::channel(Current {
            at: Position(kept.applied.as_ref().map_or(0, |id| id.index)),
            state: Arc::new(State::clone(&kept.state)),
            lineage: following.lineage(),
        });
        let kept_at = log.kept();
        let rules = log.rules();
        rules.store(crate::rules_of(&kept.state), Ordering::Release);
        kept_at.store(purge_bound(on_disk.as_ref(), base), Ordering::Release);
        let mut machine = Self {
            connection: Arc::new(Mutex::new(connection)),
            store_at,
            store,
            store_anew: false,
            whole_again: None,
            kept: Box::new(kept),
            shared: Arc::new(Shared {
                current,
                agreed: crate::agreed::Sender::new(),
                stopped: watch::Sender::new(false),
                unkept: watch::Sender::new(None),
                held: watch::Sender::new(held.clone()),
                told,
                installed: std::sync::atomic::AtomicU64::new(0),
            }),
            on_disk,
            since_kept: 0,
            keep_after_entries: KEEP_AFTER_ENTRIES,
            kept_when: Instant::now(),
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
            touched: Vec::new(),
            following,
            kept_bytes: 0,
            compared: None,
            bringing_up: true,
            brought_up: 0,
            copied: 0,
            keeping: None,
        };
        if machine.store.is_some() && machine.held.is_none() {
            machine.start_keeping()?;
        }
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

    /// Keeps the state on disk, as one statement: the row is the old state or
    /// the new one, never a part of either.
    fn keep(&mut self) -> io::Result<()> {
        self.ready();
        if crate::rules::fifth(&self.kept.state) {
            let at = KeptAt {
                applied: self.kept.applied,
                membership: self.kept.membership.clone(),
            };
            if self.store_anew {
                if let Some(mut keeping) = self.keeping.take() {
                    keeping.stop();
                }
                let store = match self.store.take() {
                    Some(store) => store,
                    None => Keeper::open(&self.store_at)?,
                };
                match store.replaced(&self.store_at, &at, &self.kept.state) {
                    Ok(store) => self.store = Some(store),
                    Err(error) => {
                        let after = self.whole_again.map_or(WHOLE_AGAIN_FIRST, |(_, after)| {
                            (after * 2).min(WHOLE_AGAIN_MOST)
                        });
                        self.whole_again = Some((std::time::Instant::now() + after, after));
                        Keeper::recovered(&self.store_at)?;
                        self.store = Some(Keeper::open(&self.store_at)?);
                        return Err(error);
                    }
                }
                self.whole_again = None;
                self.store_anew = false;
                self.kept.touched = Touched::default();
                self.kept_on_disk();
                self.start_keeping()?;
                return Ok(());
            }
            if self.keeping.is_none() && self.store.is_some() {
                self.start_keeping()?;
            }
            if self.keeping.is_some() {
                self.hand();
                if let Some(keeping) = &mut self.keeping {
                    keeping.kept(&at)?;
                }
                self.kept_on_disk();
                return Ok(());
            }
            let touched = std::mem::take(&mut self.kept.touched);
            match Keeper::fill(&self.store_at, &at, &self.kept.state) {
                Ok(store) => self.store = Some(store),
                Err(error) => {
                    let mut again = touched;
                    again.then(std::mem::take(&mut self.kept.touched));
                    self.kept.touched = again;
                    return Err(error);
                }
            }
            tracing::info!(
                at = ?self.kept.applied,
                store = %self.store_at.display(),
                "the state is kept row by row from now on: the whole copy is written one last time"
            );
        }
        let applied = serde_json::to_string(&self.kept.applied).map_err(io)?;
        let membership = serde_json::to_string(&self.kept.membership).map_err(io)?;
        let state = self.kept.state.encode_to_vec();
        self.kept_bytes = state.len();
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
        let index = self.kept.applied.as_ref().map(|id| id.index);
        let take = |table: &str| {
            connection
                .execute(
                    &format!(
                        "INSERT INTO {table} (one, applied, membership, state) VALUES (1, ?1, ?2, ?3)
                         ON CONFLICT (one) DO UPDATE SET applied = ?1, membership = ?2, state = ?3"
                    ),
                    params![applied, membership, state],
                )
                .map_err(io)
        };
        if let Some(index) = index {
            let stride = self.replay_stride;
            match (self.base, self.next) {
                (None, _) => {
                    take("replay_base")?;
                    connection
                        .execute("DELETE FROM replay_next", [])
                        .map_err(io)?;
                    self.base = Some(index);
                    self.next = None;
                }
                (Some(base), None) if index >= base + stride => {
                    take("replay_next")?;
                    self.next = Some(index);
                }
                (Some(_), Some(next)) if index >= next + stride => {
                    connection
                        .execute(
                            "INSERT INTO replay_base (one, applied, membership, state)
                             SELECT 1, applied, membership, state FROM replay_next WHERE one = 1
                             ON CONFLICT (one) DO UPDATE SET applied = excluded.applied,
                                 membership = excluded.membership, state = excluded.state",
                            [],
                        )
                        .map_err(io)?;
                    take("replay_next")?;
                    self.base = Some(next);
                    self.next = Some(index);
                }
                _ => {}
            }
        }
        drop(connection);
        if self.store.is_some() {
            self.base = None;
            self.next = None;
        }
        self.kept_on_disk();
        if self.store.is_some() && self.held.is_none() {
            self.start_keeping()?;
        }
        Ok(())
    }

    /// Says whether what is applied is kept, where a node's trouble is
    /// shown: "this node cannot keep its state: …" while the last keep
    /// failed or the keeper's thread has ended. Nothing waits for it: every
    /// change applied is in the log, which is not let go of past the last
    /// keep, and a node that starts again applies it again. A keeper whose
    /// thread ended is replaced by a keep of the state whole into a store
    /// opened anew, tried again with a back-off up to [`WHOLE_AGAIN_MOST`].
    fn say_kept(&mut self) {
        if self
            .keeping
            .as_ref()
            .is_some_and(|keeping| !keeping.running())
        {
            let why = self.keeping.as_mut().and_then(keeping::Keeping::trouble);
            if let Some(mut ended) = self.keeping.take() {
                ended.stop();
            }
            self.store_anew = true;
            self.say_unkept(why);
        }
        let trouble = match self.store_anew && crate::rules::fifth(&self.kept.state) {
            true => {
                let due = self
                    .whole_again
                    .is_none_or(|(when, _)| std::time::Instant::now() >= when);
                if !due {
                    return;
                }
                match self.keep() {
                    Ok(()) => None,
                    Err(error) => Some(error.to_string()),
                }
            }
            false => self.keeping.as_mut().and_then(keeping::Keeping::trouble),
        };
        self.say_unkept(trouble);
    }

    fn say_unkept(&self, why: Option<String>) {
        self.shared.say_unkept(why);
    }

    /// Starts keeping the state in its store on the keeper's thread: from
    /// now on a keep is handed there, and applying never waits for one.
    fn start_keeping(&mut self) -> io::Result<()> {
        let Some(store) = self.store.take() else {
            return Ok(());
        };
        let durable = store.position().map_err(io::Error::from)?;
        self.keeping = Some(keeping::Keeping::start(
            store,
            durable,
            Arc::clone(&self.kept_at),
            Arc::clone(&self.shared),
        )?);
        Ok(())
    }

    /// Hands the keeper what the changes since the last hand touched, with
    /// the version readers hold when it stands where the state as applied
    /// does (always, right after a batch is handed over), else a copy of the
    /// state as applied. Never waits.
    fn hand(&mut self) {
        let Some(keeping) = &mut self.keeping else {
            return;
        };
        let at = self.kept.applied.as_ref().map_or(0, |id| id.index);
        let published = {
            let current = self.shared.current.borrow();
            (current.at.0 == at).then(|| Arc::clone(&current.state))
        };
        let state = published.unwrap_or_else(|| Arc::new(State::clone(&self.kept.state)));
        keeping.hand(keeping::Hand {
            at: KeptAt {
                applied: self.kept.applied,
                membership: self.kept.membership.clone(),
            },
            touched: std::mem::take(&mut self.kept.touched),
            state,
        });
    }

    /// Says the state as applied is kept: the log may be purged up to it,
    /// or up to the replay base while the state is kept whole.
    fn kept_on_disk(&mut self) {
        self.on_disk = self.kept.applied;
        self.kept_at.store(
            purge_bound(self.on_disk.as_ref(), self.base),
            Ordering::Release,
        );
        self.since_kept = 0;
        self.kept_when = Instant::now();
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

    fn unkept(&self) -> bool {
        self.on_disk != self.kept.applied
    }

    /// Hands readers a copy of the state as applied, which replaced it whole:
    /// the copies readers held before show another state and are let go.
    fn publish(&mut self) {
        self.behind = false;
        self.batches.clear();
        self.unpublished.clear();
        self.touched.clear();
        for (_, spare) in self.spares.drain(..) {
            self.dropper.hand(spare);
        }
        self.rules
            .store(crate::rules_of(&self.kept.state), Ordering::Release);
        let replaced = self.shared.current.send_replace(Current {
            at: Position(self.kept.applied.as_ref().map_or(0, |id| id.index)),
            state: Arc::new(State::clone(&self.kept.state)),
            lineage: self.following.anew(),
        });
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
        let lineage = self.following.stepped(std::mem::take(&mut self.touched));
        let at = self.kept.applied.as_ref().map_or(0, |id| id.index);
        self.rules
            .store(crate::rules_of(&self.kept.state), Ordering::Release);
        let state = Arc::new(*std::mem::take(&mut self.kept.state));
        let replaced = self.shared.current.send_replace(Current {
            at: Position(at),
            state,
            lineage,
        });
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
        *self.kept.state = state;
    }

    /// Makes the state as applied a copy of what readers have.
    fn copy(&mut self, current: &State) {
        *self.kept.state = current.clone();
        self.copied += 1;
        crate::raft::metrics::copy_copied();
        tracing::debug!(
            at = self.kept.applied.as_ref().map(|id| id.index),
            "a copy of the state is made from what readers have"
        );
    }

    /// A snapshot of the state as kept: from rules 5 a version of it, sent
    /// row by row; below them its bytes. One set aside goes as it came.
    fn snapshot(&self) -> SnapshotOf<Types, Snapshot> {
        if let Some((meta, snapshot)) = &self.set_aside {
            return SnapshotOf::<Types, Snapshot> {
                meta: meta.clone(),
                snapshot: Snapshot::Whole(snapshot.clone()),
            };
        }
        let snapshot = match crate::rules::fifth(&self.kept.state) {
            true => Snapshot::Version(Arc::new(State::clone(&self.kept.state))),
            false => Snapshot::Whole(self.kept.state.encode_to_vec()),
        };
        SnapshotOf::<Types, Snapshot> {
            meta: SnapshotMetaOf::<Types> {
                last_log_id: self.kept.applied,
                last_membership: self.kept.membership.clone(),
            },
            snapshot,
        }
    }

    /// Installs the store a state sent row by row was written into at
    /// `received`: it takes the place of the store this node keeps its
    /// state in, which is let go of, and its state becomes the state as
    /// applied, kept as it is.
    fn install_received(
        &mut self,
        meta: &SnapshotMetaOf<Types>,
        received: &Path,
    ) -> io::Result<Option<State>> {
        let store = Keeper::open(received)?;
        let Some((at, mut state)) = store.read().map_err(io::Error::from)? else {
            return Err(io::Error::other(
                "the store received holds no state: it is not installed",
            ));
        };
        if at.applied != meta.last_log_id {
            return Err(io::Error::other(format!(
                "the store received stands at {:?}, and the snapshot says {:?}",
                at.applied, meta.last_log_id
            )));
        }
        if let Err(why) = can_follow(self.applies, crate::rules_of(&state)) {
            tracing::error!(at = ?meta.last_log_id, "this node is held up: the snapshot it was sent is set aside for a build that can follow it: {why}");
            self.set_snapshot_aside(meta, state.encode_to_vec())?;
            self.shared.held.send_replace(Some(why.clone()));
            self.held = Some(why);
            return Ok(None);
        }
        drop(store);
        if let Some(mut keeping) = self.keeping.take() {
            keeping.stop();
        }
        drop(self.store.take());
        self.store = Some(Keeper::installed_from(&self.store_at, received)?);
        state.take_touched();
        Ok(Some(state))
    }
}

pub struct Builder(SnapshotOf<Types, Snapshot>);

impl RaftSnapshotBuilder<Types> for Builder {
    type SnapshotData = Snapshot;

    async fn build_snapshot(&mut self) -> Result<SnapshotOf<Types, Snapshot>, io::Error> {
        Ok(self.0.clone())
    }
}

impl RaftStateMachine<Types> for Machine {
    type SnapshotData = Snapshot;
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
        self.ready();
        self.say_kept();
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
            let (outcome, told, collected, touched) =
                applied_one_noting(&mut self.kept, &self.shared.told, entry)?;
            if let Some(told) = &told {
                self.unpublished.push((told.change.clone(), collected));
            }
            self.touched.push(touched);
            agreed.extend(told);
            self.since_kept += 1;
            if let Some(responder) = responder {
                answers.push((responder, Applied { at, outcome }));
            }
        }
        self.hand_over();
        if self.keeping.is_none() && self.store.is_some() && self.held.is_none() && !self.store_anew
        {
            self.start_keeping()?;
        }
        self.hand();
        for agreed in agreed {
            self.shared.agreed.send(agreed);
        }
        for (responder, applied) in answers {
            responder.send(applied);
        }
        tokio::task::yield_now().await;
        self.ready();
        if self.keeping.is_none()
            && !self.store_anew
            && (self.since_kept >= self.keep_after_entries
                || self.kept_when.elapsed() >= KEEP_AFTER)
        {
            if let Err(error) = self.keep() {
                tracing::warn!(%error, "the state could not be kept: the node goes on applying, and its log is kept from its last keep");
            }
        }
        Ok(())
    }

    async fn get_snapshot_builder(&mut self) -> Self::SnapshotBuilder {
        self.ready();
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
        snapshot: Snapshot,
    ) -> Result<(), io::Error> {
        let (state, received) = match snapshot {
            Snapshot::Received(at) => match self.install_received(meta, &at)? {
                Some(state) => (state, true),
                None => return Ok(()),
            },
            Snapshot::Version(state) => (Arc::unwrap_or_clone(state), false),
            Snapshot::Whole(snapshot) => {
                let state = match State::decode(&snapshot) {
                    Err(crate::state::Unreadable::Bytes(error)) => return Err(io(error)),
                    Err(unread) => Err(format!("the snapshot: {unread}")),
                    Ok(state) => can_follow(self.applies, crate::rules_of(&state)).map(|()| state),
                };
                match state {
                    Ok(state) => (state, false),
                    Err(why) => {
                        tracing::error!(at = ?meta.last_log_id, "this node is held up: the snapshot it was sent is set aside for a build that can follow it: {why}");
                        self.set_snapshot_aside(meta, snapshot)?;
                        self.shared.held.send_replace(Some(why.clone()));
                        self.held = Some(why);
                        return Ok(());
                    }
                }
            }
        };
        if self.set_aside.is_some() {
            self.forget_aside()?;
        }
        *self.kept = Kept::whole(meta.last_log_id, meta.last_membership.clone(), state);
        self.store_anew = !received && (self.store.is_some() || self.keeping.is_some());
        self.base = None;
        self.next = None;
        self.behind = false;
        match received {
            true => {
                self.kept.touched = Touched::default();
                self.kept_on_disk();
                if self.store.is_some() && self.held.is_none() {
                    self.start_keeping()?;
                }
            }
            false => {
                if let Err(error) = self.keep() {
                    tracing::warn!(%error, at = ?meta.last_log_id, "the snapshot installed could not be kept: the node goes on, and keeps it again");
                }
            }
        }
        self.shared.installed.fetch_add(1, Ordering::AcqRel);
        self.publish();
        Ok(())
    }

    async fn get_current_snapshot(
        &mut self,
    ) -> Result<Option<SnapshotOf<Types, Snapshot>>, io::Error> {
        self.ready();
        if self.unkept()
            && let Err(error) = self.keep()
        {
            tracing::warn!(%error, "the state could not be kept before a snapshot of it: the snapshot is sent from memory");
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
mod agreed_tests;

#[cfg(test)]
mod keeping_tests;

#[cfg(test)]
mod versions_tests;

#[cfg(test)]
mod same_key_tests;

#[cfg(test)]
mod answered_tests;

#[cfg(test)]
mod base_tests;

#[cfg(test)]
mod held_tests;

#[cfg(test)]
mod fourth_tests;

#[cfg(test)]
mod fifth_tests;

#[cfg(test)]
mod kept_rows_tests;

#[cfg(test)]
mod replay_tests;

#[cfg(test)]
mod replaced_tests;

#[cfg(test)]
mod copies_tests;

#[cfg(test)]
mod compact_tests;

#[cfg(test)]
mod same_tests;

#[cfg(test)]
mod across_tests;
