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

pub async fn start(
    name: &NodeName,
    keep: &Path,
    network: Network,
) -> Result<(Raft, Arc<Shared>), Unstarted> {
    std::fs::create_dir_all(keep).map_err(Unstarted::Log)?;
    let mut log = Log::open(&keep.join("log")).map_err(Unstarted::Log)?;
    let machine = Machine::open(&keep.join("state.sqlite"), &mut log)
        .await
        .map_err(Unstarted::State)?;
    let shared = machine.shared();
    let config = openraft::Config {
        cluster_name: "virtax".to_owned(),
        heartbeat_interval: 250,
        election_timeout_min: 1000,
        election_timeout_max: ELECTION_TIMEOUT_MAX,
        allow_log_reversion: Some(true),
        ..Default::default()
    }
    .validate()
    .map_err(|error| Unstarted::Raft(error.into()))?;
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
