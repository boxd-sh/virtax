use std::sync::Arc;
use std::time::SystemTime;

use prost::Message;
use tonic::Status;
use virtax_cluster::Cluster;
use virtax_cluster::apply::Outcome;
use virtax_cluster::proto::{Change, change};

use crate::failure;

#[derive(Clone)]
pub struct Api {
    pub cluster: Arc<Cluster>,
    pub signing: crate::signing::Signing,
    pub events: Arc<crate::events::Log>,
    pub workers: crate::channels::Channels,
    pub stop: tokio_util::sync::CancellationToken,
    pub raise: Arc<crate::build::Watch>,
}

impl Api {
    pub fn new(cluster: Arc<Cluster>) -> Self {
        Self {
            cluster,
            signing: crate::signing::Signing::default(),
            events: Arc::default(),
            workers: crate::channels::Channels::default(),
            stop: tokio_util::sync::CancellationToken::new(),
            raise: Arc::default(),
        }
    }

    /// A stream that ends the moment this node is told to stop, so that a
    /// follower does not hold the node's stop for its grace period; it asks
    /// again, with `after` for events.
    pub fn ending<S>(&self, stream: S) -> Ending<S>
    where
        S: tokio_stream::Stream + Send + 'static,
    {
        Ending {
            stream: Box::pin(stream),
            stop: Box::pin(self.stop.clone().cancelled_owned()),
        }
    }

    pub fn state(&self) -> Arc<virtax_cluster::state::State> {
        self.cluster.repository().merged()
    }

    pub async fn propose<A: Message + Default>(&self, change: change::Change) -> Result<A, Status> {
        self.propose_at(change).await.map(|(_, answer)| answer)
    }

    /// As [`Api::propose`], with where the change was agreed.
    pub async fn propose_at<A: Message + Default>(
        &self,
        change: change::Change,
    ) -> Result<(virtax_cluster::Position, A), Status> {
        let (at, outcome) = self
            .cluster
            .proposer()
            .propose(Change {
                change: Some(change),
            })
            .await
            .map_err(|error| failure::not_proposed(&error))?;
        self.cluster
            .repository()
            .reached(at)
            .await
            .map_err(|held| Status::unavailable(held.to_string()))?;
        match outcome {
            Some(Outcome::Done(answer)) => answer
                .decode::<A>()
                .map(|answer| (at, answer))
                .map_err(|error| Status::internal(error.to_string())),
            Some(Outcome::Refused(refusal)) => Err(failure::of_refusal(refusal)),
            None => Err(Status::internal("the change was agreed without an answer")),
        }
    }
}

pub fn now() -> prost_types::Timestamp {
    prost_types::Timestamp::from(SystemTime::now())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Network,
    Disk,
    Machine,
    Point,
    Port,
    Host,
    Gateway,
    SshKey,
    Certificate,
    Zone,
    Store,
    Key,
    Layer,
    Attempt,
    Nonce,
    Pairing,
    Credential,
}

impl Kind {
    const fn starts(self) -> &'static str {
        match self {
            Self::Network => "net",
            Self::Disk => "dsk",
            Self::Machine => "mch",
            Self::Point => "pnt",
            Self::Port => "prt",
            Self::Host => "hst",
            Self::Gateway => "gtw",
            Self::SshKey => "shk",
            Self::Certificate => "crt",
            Self::Zone => "zon",
            Self::Store => "sto",
            Self::Key => "key",
            Self::Credential => "rgc",
            Self::Layer => "lyr",
            Self::Attempt => "att",
            Self::Nonce => "non",
            Self::Pairing => "par",
        }
    }
}

pub fn random_hex(bytes: usize) -> String {
    let mut random = vec![0u8; bytes];
    // SAFETY: the buffer is valid for writes of its whole length for the duration of the call.
    let filled = unsafe { libc::getrandom(random.as_mut_ptr().cast(), random.len(), 0) };
    if usize::try_from(filled).ok() != Some(random.len()) {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        for (at, byte) in random.iter_mut().enumerate() {
            *byte = nanos.to_le_bytes()[at % 16] ^ u8::try_from(at % 256).unwrap_or(0);
        }
    }
    random.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn new_id(kind: Kind) -> String {
    format!("{}_{}", kind.starts(), random_hex(10))
}

impl Api {
    pub fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, Status> {
        let key = self.cluster.common().kek.as_ref().ok_or_else(|| {
            Status::failed_precondition("the configuration has no kek to keep secrets with")
        })?;
        virtax_cluster::kek::open(key, sealed).map_err(|error| Status::internal(error.to_string()))
    }

    pub fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, Status> {
        let key = self.cluster.common().kek.as_ref().ok_or_else(|| {
            Status::failed_precondition("the configuration has no kek to keep secrets with")
        })?;
        virtax_cluster::kek::seal(key, plain).map_err(|error| Status::internal(error.to_string()))
    }
}

#[cfg(test)]
mod ending_tests;

/// A stream that ends once its node is told to stop; see [`Api::ending`].
pub struct Ending<S> {
    stream: std::pin::Pin<Box<S>>,
    stop: std::pin::Pin<Box<tokio_util::sync::WaitForCancellationFutureOwned>>,
}

impl<S: tokio_stream::Stream> tokio_stream::Stream for Ending<S> {
    type Item = S::Item;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        if std::future::Future::poll(self.stop.as_mut(), context).is_ready() {
            return std::task::Poll::Ready(None);
        }
        self.stream.as_mut().poll_next(context)
    }
}

impl Api {
    /// The answer to an operation whose change only the rules `needs` know,
    /// while the cluster applies older ones: the nodes that hold the raise
    /// back.
    pub fn rules_not_agreed(&self, state: &virtax_cluster::proto::State, needs: u32) -> Status {
        let controls: Vec<String> = self
            .cluster
            .controls()
            .iter()
            .map(|control| control.name.to_string())
            .collect();
        let waits_for = virtax_cluster::rules::raise(state, &controls)
            .map(|raise| raise.waits_for.into_iter().map(|one| one.node).collect())
            .unwrap_or_default();
        crate::failure::failure(
            tonic::Code::Unavailable,
            "the cluster's nodes do not all run a build that can do this yet",
            "virtax.control.machine.RulesNotAgreed",
            &virtax_control_api::machine::RulesNotAgreed {
                needs,
                agreed: virtax_cluster::rules_of(state),
                waits_for,
            },
        )
    }
}
