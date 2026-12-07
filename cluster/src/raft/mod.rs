pub(crate) mod entry;
mod log;
mod machine;
#[cfg(feature = "telemetry")]
pub mod metrics;
#[cfg(not(feature = "telemetry"))]
pub mod metrics {
    use std::sync::Arc;

    use crate::{Control, Repository};

    pub struct MetricsGuard;

    pub fn observe(_: &super::Raft, _: &[Control], _: Arc<Repository>) -> MetricsGuard {
        MetricsGuard
    }

    pub fn proposed(_: &'static str) {}

    pub fn copy_differed() {}

    pub fn copy_brought_up() {}

    pub fn copy_copied() {}
}
mod network;

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::apply::Outcome;
use crate::node::NodeName;

pub use log::Log;
pub use machine::{Current, Machine, Shared};
pub use network::Network;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceEnvelope {
    pub traceparent: String,
    pub tracestate: Option<String>,
}

impl From<virtax_program::TraceContext> for TraceEnvelope {
    fn from(trace: virtax_program::TraceContext) -> Self {
        Self {
            traceparent: trace.traceparent,
            tracestate: trace.tracestate,
        }
    }
}

impl From<TraceEnvelope> for virtax_program::TraceContext {
    fn from(trace: TraceEnvelope) -> Self {
        Self {
            traceparent: trace.traceparent,
            tracestate: trace.tracestate,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub from: String,
    pub change: Vec<u8>,
    #[serde(default)]
    pub trace: Option<TraceEnvelope>,
}

impl fmt::Display for Proposal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a change from {}", self.from)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Applied {
    pub at: u64,
    pub outcome: Option<Outcome>,
}

openraft::declare_raft_types!(
    pub Types:
        D = Proposal,
        R = Applied,
        Node = openraft::BasicNode,
);

pub type Raft = openraft::Raft<Types, Machine>;

pub fn id(name: &NodeName) -> u64 {
    name.as_str()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

#[derive(Debug, thiserror::Error)]
pub enum Unstarted {
    #[error("cannot keep the log")]
    Log(#[source] std::io::Error),
    #[error("cannot keep the state")]
    State(#[source] std::io::Error),
    #[error("raft would not start")]
    Raft(#[source] anyhow::Error),
}

pub const ELECTION_TIMEOUT_MAX: u64 = 2000;

/// Starts this node's share of the cluster; `tells_machines` on a node that
/// tells what each change did to machines, as a control node does.
pub async fn start(
    name: &NodeName,
    keep: &Path,
    network: Network,
    tells_machines: bool,
) -> Result<(Raft, Arc<Shared>), Unstarted> {
    start_applying(name, keep, network, crate::APPLIES, tells_machines).await
}

/// Brings a COPY of a node's keep from a snapshot it set aside (which this
/// build installs, or is held up on), else from its replay base, else from
/// the state kept there when the log no longer follows the base, to everything its log
/// has committed, by this build's rules, and answers where it started, how
/// far it came and the state. It refuses a log that lacks an entry after the
/// state it starts from (purged past it), and a copy this build is held up on.
/// Never point it at a keep a node uses: it writes the base over the kept
/// state.
pub async fn replay(keep: &Path) -> std::io::Result<(Option<u64>, u64, crate::proto::State)> {
    use openraft::storage::RaftLogStorage;
    let index_of = |applied: String| {
        serde_json::from_str::<Option<openraft::type_config::alias::LogIdOf<Types>>>(&applied)
            .ok()
            .flatten()
            .map(|id| id.index)
    };
    let mut log = Log::open(&keep.join("log"))?;
    let purged = log
        .get_log_state()
        .await?
        .last_purged_log_id
        .map(|id| id.index);
    let connection =
        rusqlite::Connection::open(keep.join("state.sqlite")).map_err(std::io::Error::other)?;
    let kept: Option<u64> = connection
        .query_row("SELECT applied FROM kept", [], |row| {
            row.get::<_, String>(0)
        })
        .ok()
        .and_then(index_of);
    let base: Option<u64> = connection
        .query_row("SELECT applied FROM replay_base", [], |row| {
            row.get::<_, String>(0)
        })
        .ok()
        .and_then(index_of)
        .filter(|base| purged.is_none_or(|purged| purged <= *base))
        .filter(|base| kept.is_some_and(|kept| *base <= kept));
    let aside: Option<u64> = connection
        .query_row("SELECT meta FROM set_aside", [], |row| {
            row.get::<_, String>(0)
        })
        .ok()
        .and_then(|meta| {
            serde_json::from_str::<openraft::type_config::alias::SnapshotMetaOf<Types>>(&meta).ok()
        })
        .and_then(|meta| meta.last_log_id)
        .map(|id| id.index);
    let kept = match (aside, base) {
        (Some(aside), _) => Some(aside),
        (None, Some(base)) => {
            connection
                .execute(
                    "UPDATE kept SET applied = b.applied, membership = b.membership, state = b.state
                     FROM (SELECT applied, membership, state FROM replay_base) AS b",
                    [],
                )
                .map_err(std::io::Error::other)?;
            Some(base)
        }
        (None, None) => kept,
    };
    drop(connection);
    if let Some(purged) = purged
        && kept.is_none_or(|kept| purged > kept)
    {
        return Err(std::io::Error::other(format!(
            "the log is purged up to {purged}, past the kept state at {kept:?}: entries after the kept state are missing, so nothing can be replayed"
        )));
    }
    if let Some(committed) = log.read_committed().await?.map(|id| id.index) {
        use openraft::RaftLogReader;
        let next = kept.map_or(0, |kept| kept + 1);
        if committed >= next && log.try_get_log_entries(next..next + 1).await?.is_empty() {
            return Err(std::io::Error::other(format!(
                "the log lacks entry {next}, the one after the kept state: nothing can be replayed"
            )));
        }
    }
    let machine = Machine::open(&keep.join("state.sqlite"), &mut log).await?;
    if let Some(why) = machine.shared().held() {
        return Err(std::io::Error::other(format!("held up: {why}")));
    }
    let current = machine.shared().current();
    Ok((kept, current.at.0, current.state.as_ref().clone()))
}

/// `start`, for a build that applies `applies`.
pub(crate) async fn start_applying(
    name: &NodeName,
    keep: &Path,
    network: Network,
    applies: crate::proto::Applies,
    tells_machines: bool,
) -> Result<(Raft, Arc<Shared>), Unstarted> {
    std::fs::create_dir_all(keep).map_err(Unstarted::Log)?;
    let mut log = Log::open(&keep.join("log")).map_err(Unstarted::Log)?;
    let mut machine = Machine::open_applying(&keep.join("state.sqlite"), &mut log, applies)
        .await
        .map_err(Unstarted::State)?;
    if tells_machines {
        machine.tell_machines();
    }
    let shared = machine.shared();
    let config = openraft::Config {
        cluster_name: "virtax".to_owned(),
        heartbeat_interval: 250,
        election_timeout_min: 1000,
        election_timeout_max: ELECTION_TIMEOUT_MAX,
        allow_log_reversion: Some(true),
        max_payload_entries: crate::sizes::ENTRIES_AT_ONCE,
        ..Default::default()
    }
    .validate()
    .map_err(|error| Unstarted::Raft(error.into()))?;
    let network = network.following(log.rules());
    let raft = Raft::new(id(name), Arc::new(config), network, log, machine)
        .await
        .map_err(|error| Unstarted::Raft(error.into()))?;
    Ok((raft, shared))
}

pub(crate) fn io(error: impl std::error::Error + Send + Sync + 'static) -> std::io::Error {
    std::io::Error::other(error)
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Appended {
    Done(Option<openraft::type_config::alias::LogIdOf<Types>>),
    Conflict(openraft::type_config::alias::LogIdOf<Types>),
    HigherVote(openraft::type_config::alias::VoteOf<Types>),
}

impl From<openraft::raft::AppendResult<Types>> for Appended {
    fn from(result: openraft::raft::AppendResult<Types>) -> Self {
        match result {
            Ok(last) => Self::Done(last),
            Err(openraft::raft::AppendError::Conflict { log_id, .. }) => Self::Conflict(log_id),
            Err(openraft::raft::AppendError::HigherVote(vote)) => Self::HigherVote(vote),
        }
    }
}

impl From<Appended> for openraft::raft::AppendResult<Types> {
    fn from(appended: Appended) -> Self {
        match appended {
            Appended::Done(last) => Ok(last),
            Appended::Conflict(log_id) => {
                Err(openraft::raft::AppendError::Conflict { log_id, hint: None })
            }
            Appended::HigherVote(vote) => Err(openraft::raft::AppendError::HigherVote(vote)),
        }
    }
}
