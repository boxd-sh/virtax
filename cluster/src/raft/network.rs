use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use openraft::error::{NetworkError, RPCError, ReplicationClosed, StreamingError, Unreachable};
use openraft::network::{Backoff, RPCOption, RaftNetworkFactory};
use openraft::raft::{
    AppendEntriesRequest, AppendResult, SnapshotResponse, VoteRequest, VoteResponse,
};
use openraft::type_config::alias::{SnapshotOf, VoteOf};
use openraft::{BasicNode, RaftNetworkV2};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tonic::transport::Channel;

use super::{Snapshot, Types};
use crate::ports;
use crate::proof::{Carry, NodeProof};
use crate::proto::replica_client::ReplicaClient;
use crate::proto::restore_piece::Piece;
use crate::proto::{
    LearnRequest, RestoreHeader, RestorePiece, RestoreTrailer, RestoredCount, RestoredRow,
    RestoredRows, VoteRequest as Asked,
};
use crate::sizes::{BYTES_AT_ONCE, LARGEST_MESSAGE};

mod answering;
use answering::{Answering, Node};
pub use answering::{NotFollowing, Silence};

/// How long a state sent whole may go with none of its pieces taken into the
/// channel's send buffer before the call is given up: it is bounded by its
/// progress, never by how long it lasts.
const STALLED: Duration = virtax_program::WATCH_UNACKNOWLEDGED;

/// The least time a batch of changes is given to be taken, written and
/// answered, and the least rate its bytes are given to travel at. A call
/// is given up once it takes longer than that: a node is cut when its link
/// carries less than about 1 Mbit/s for a full batch, or when it takes more
/// than ten seconds to write one. A host that is gone, or a program held
/// still, is found sooner by the channel's pings, whatever a call waits for.
const APPEND_LEAST: Duration = Duration::from_secs(10);
const APPEND_LEAST_RATE: u64 = 1_000_000 / 8;

/// How long `bytes` take at [`APPEND_LEAST_RATE`].
fn at_least_rate(bytes: u64) -> Duration {
    Duration::from_micros(bytes.saturating_mul(1_000_000) / APPEND_LEAST_RATE)
}

/// The pause before each try again to send to a node that could not be
/// reached: doubling from the first to the last, which then holds. A node
/// that is back is tried within the last.
const FIRST_PAUSE: Duration = Duration::from_millis(200);
const LAST_PAUSE: Duration = Duration::from_secs(3);

fn pauses() -> impl Iterator<Item = Duration> {
    std::iter::successors(Some(FIRST_PAUSE), |pause| {
        Some(pause.saturating_mul(2).min(LAST_PAUSE))
    })
}

/// How long a batch of `bytes` is given, and never less than `budget`.
fn append_budget(bytes: usize, budget: Duration) -> Duration {
    let travels = at_least_rate(u64::try_from(bytes).unwrap_or(u64::MAX));
    budget.max(APPEND_LEAST.saturating_add(travels))
}

#[derive(Clone)]
pub struct Network {
    proof: NodeProof,
    /// The rules of the state this node has applied: from rules 3 on,
    /// entries are sent compact to a peer that reads them.
    rules: Arc<AtomicU32>,
    answering: Arc<Answering>,
}

impl Network {
    pub fn new(proof: NodeProof) -> Self {
        Self {
            proof,
            rules: Arc::new(AtomicU32::new(0)),
            answering: Arc::default(),
        }
    }

    /// The nodes this node sends changes to and cannot bring up to date now.
    pub(crate) fn not_following(&self) -> Vec<NotFollowing> {
        self.answering.not_following()
    }

    /// Forgets every node but those of `members`, by their ids.
    pub(crate) fn keep_only(&self, members: &std::collections::BTreeSet<u64>) {
        self.answering.keep_only(members);
    }

    /// This network, sending by the rules `rules` holds.
    pub(crate) fn following(self, rules: Arc<AtomicU32>) -> Self {
        Self { rules, ..self }
    }
}

pub struct Peer {
    replica: Result<
        ReplicaClient<tonic::service::interceptor::InterceptedService<Channel, Carry>>,
        String,
    >,
    rules: Arc<AtomicU32>,
    /// Whether the peer said, in its last answer, that it reads entries sent
    /// compact. Taken from every answer: a peer given a build that does not
    /// say it is sent text again from the next request on.
    reads_compact: bool,
    /// The peer's address, and whether it was last sent entries compact, to
    /// say so when that changes.
    at: String,
    sent_compact: bool,
    heard: Arc<Node>,
}

impl RaftNetworkFactory<Types> for Network {
    type Network = Peer;

    async fn new_client(&mut self, target: u64, node: &BasicNode) -> Peer {
        Peer {
            replica: virtax_program::node_channel(&node.addr, ports::REPLICA)
                .map(|channel| {
                    ReplicaClient::with_interceptor(channel, self.proof.carry())
                        .max_decoding_message_size(LARGEST_MESSAGE)
                        .max_encoding_message_size(LARGEST_MESSAGE)
                })
                .map_err(|error| error.to_string()),
            rules: Arc::clone(&self.rules),
            reads_compact: false,
            at: node.addr.clone(),
            sent_compact: false,
            heard: self.answering.node(target, &node.addr),
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Failed(String);

fn unreachable<E: std::error::Error>(why: impl ToString) -> RPCError<Types, E> {
    RPCError::Unreachable(Unreachable::new(&Failed(why.to_string())))
}

fn encode<T: Serialize, E: std::error::Error>(value: &T) -> Result<Vec<u8>, RPCError<Types, E>> {
    serde_json::to_vec(value).map_err(|error| RPCError::Network(NetworkError::new(&error)))
}

/// How many bytes `value` takes as it travels.
fn size<T: Serialize>(value: &T) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    match serde_json::to_writer(&mut count, value) {
        Ok(()) => count.0,
        Err(_) => usize::MAX,
    }
}

/// The first of `rpc`'s entries that together take no more than `most`
/// bytes as they travel (`compact` or as text), and always the first one:
/// the follower answers how far it got, and the leader sends the rest next.
fn bounded(
    mut rpc: AppendEntriesRequest<Types>,
    most: usize,
    compact: bool,
) -> AppendEntriesRequest<Types> {
    let mut taken = 0usize;
    let keep = rpc
        .entries
        .iter()
        .position(|entry| {
            let travels = match compact {
                true => super::entry::encode(entry, true).map_or(usize::MAX, |bytes| bytes.len()),
                false => size(entry),
            };
            taken = taken.saturating_add(travels);
            taken > most
        })
        .map_or(rpc.entries.len(), |over| over.max(1));
    rpc.entries.truncate(keep);
    rpc
}

/// What a call to a node carries: whether its answer says that changes
/// reach the node. A heartbeat's answer does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Carries {
    Changes,
    Nothing,
}

/// `call`, given up after `budget` as a call to a node that cannot be
/// reached, and told to `heard`: its failure always, its answer when it
/// `carries` changes.
async fn within<T, E: std::error::Error>(
    heard: &Node,
    budget: Duration,
    carries: Carries,
    call: impl Future<Output = Result<T, RPCError<Types, E>>>,
) -> Result<T, RPCError<Types, E>> {
    let started = tokio::time::Instant::now();
    let answer = match tokio::time::timeout_at(started + budget, call).await {
        Ok(answer) => answer,
        Err(_) => {
            heard.failed(Silence::Unanswered, started.elapsed());
            return Err(unreachable(format!(
                "no answer within {budget:?}, the time the leader allows the call"
            )));
        }
    };
    match (&answer, carries) {
        (Err(RPCError::Unreachable(_)), _) => {
            heard.failed(Silence::Unreachable, started.elapsed());
        }
        (Ok(_) | Err(_), Carries::Changes) => heard.answered(),
        (Ok(_) | Err(_), Carries::Nothing) => {}
    }
    answer
}

fn decode<T: DeserializeOwned, E: std::error::Error>(
    bytes: &[u8],
) -> Result<T, RPCError<Types, E>> {
    serde_json::from_slice::<Result<T, String>>(bytes)
        .map_err(|error| RPCError::Network(NetworkError::new(&error)))?
        .map_err(|error| RPCError::Network(NetworkError::new(&Failed(error))))
}

impl Peer {
    fn replica<E: std::error::Error>(
        &mut self,
    ) -> Result<
        &mut ReplicaClient<tonic::service::interceptor::InterceptedService<Channel, Carry>>,
        RPCError<Types, E>,
    > {
        self.replica
            .as_mut()
            .map_err(|why| unreachable(why.clone()))
    }
}

impl RaftNetworkV2<Types> for Peer {
    type SnapshotData = Snapshot;

    fn backoff(&self) -> Option<Backoff> {
        Some(Backoff::new(pauses()))
    }

    async fn append_entries(
        &mut self,
        rpc: AppendEntriesRequest<Types>,
        option: RPCOption,
    ) -> Result<AppendResult<Types>, RPCError<Types>> {
        self.appended(rpc, option.soft_ttl()).await
    }

    async fn vote(
        &mut self,
        rpc: VoteRequest<Types>,
        option: RPCOption,
    ) -> Result<VoteResponse<Types>, RPCError<Types>> {
        let budget = option.hard_ttl();
        tokio::time::timeout(budget, self.voted(rpc))
            .await
            .unwrap_or_else(|_| {
                Err(unreachable(format!(
                    "no vote within {budget:?}, the time an election allows it"
                )))
            })
    }

    async fn full_snapshot(
        &mut self,
        vote: VoteOf<Types>,
        snapshot: SnapshotOf<Types, Snapshot>,
        cancel: impl Future<Output = ReplicationClosed> + openraft::OptionalSend + 'static,
        _option: RPCOption,
    ) -> Result<SnapshotResponse<Types>, StreamingError<Types>> {
        let started = tokio::time::Instant::now();
        let progress = Arc::new(Progress::default());
        let heard = Arc::clone(&self.heard);
        let sent = self.sent_whole(vote, snapshot, Arc::clone(&progress));
        let answer = tokio::select! {
            closed = cancel => Err(StreamingError::Closed(closed)),
            stalled = progress.stalled() => {
                heard.failed(Silence::Unanswered, started.elapsed());
                return Err(StreamingError::Unreachable(Unreachable::new(&Failed(stalled.to_string()))));
            }
            sent = sent => sent,
        };
        match &answer {
            Err(StreamingError::Unreachable(_)) => {
                heard.failed(Silence::Unreachable, started.elapsed());
            }
            Ok(_) => heard.answered(),
            Err(_) => {}
        }
        answer
    }
}

/// How far a state sent whole has gone: the pieces the channel has taken
/// from it into its send buffer, which it takes as the node reads what came
/// before, their bytes, and whether the last of them is taken.
#[derive(Default)]
struct Progress {
    taken: AtomicU64,
    bytes: AtomicU64,
    whole: AtomicBool,
}

/// Why a state sent whole was given up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stalled {
    /// No piece was taken for [`STALLED`].
    Taken,
    /// The last piece was taken, and the node had not answered that it keeps
    /// the state after [`STALLED`] and the state's bytes at the least rate.
    Kept(Duration),
}

impl std::fmt::Display for Stalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Taken => write!(f, "no piece of the state was taken for {STALLED:?}"),
            Self::Kept(waited) => write!(
                f,
                "the node did not answer that it keeps the state within {waited:?} of its last piece"
            ),
        }
    }
}

impl Progress {
    /// Ends once [`STALLED`] passes with no piece taken while pieces are left
    /// to take, or, once the last is taken, when the node has not answered
    /// within [`STALLED`] and the state's bytes at the least rate: time for
    /// what is still on its way to reach it, and for it to keep the state.
    async fn stalled(&self) -> Stalled {
        loop {
            if self.whole.load(Ordering::Relaxed) {
                let waits =
                    STALLED.saturating_add(at_least_rate(self.bytes.load(Ordering::Relaxed)));
                tokio::time::sleep(waits).await;
                return Stalled::Kept(waits);
            }
            let before = self.taken.load(Ordering::Relaxed);
            tokio::time::sleep(STALLED).await;
            if !self.whole.load(Ordering::Relaxed) && self.taken.load(Ordering::Relaxed) == before {
                return Stalled::Taken;
            }
        }
    }
}

impl Peer {
    async fn appended(
        &mut self,
        rpc: AppendEntriesRequest<Types>,
        budget: Duration,
    ) -> Result<AppendResult<Types>, RPCError<Types>> {
        let compact =
            self.reads_compact && self.rules.load(Ordering::Acquire) >= super::entry::COMPACT_RULES;
        if compact != self.sent_compact && !rpc.entries.is_empty() {
            self.sent_compact = compact;
            match compact {
                true => {
                    tracing::info!(peer = %self.at, "this node sends the peer the cluster's changes compact, as rules 3 have it")
                }
                false => {
                    tracing::info!(peer = %self.at, "this node sends the peer the cluster's changes as text again: its build does not say it reads them compact")
                }
            }
        }
        let mut rpc = bounded(rpc, BYTES_AT_ONCE, compact);
        let carries = match rpc.entries.is_empty() {
            true => Carries::Nothing,
            false => Carries::Changes,
        };
        let entries = match compact {
            true => std::mem::take(&mut rpc.entries)
                .iter()
                .map(|entry| super::entry::encode(entry, true))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| RPCError::Network(NetworkError::new(&error)))?,
            false => Vec::new(),
        };
        let raft = encode(&rpc)?;
        let budget = append_budget(
            raft.len() + entries.iter().map(Vec::len).sum::<usize>(),
            budget,
        );
        let heard = Arc::clone(&self.heard);
        let replica = self.replica()?;
        let answer = within(&heard, budget, carries, async {
            replica
                .learn(LearnRequest {
                    changes: Vec::new(),
                    raft,
                    entries,
                })
                .await
                .map_err(unreachable)
        })
        .await?
        .into_inner();
        self.reads_compact = answer.reads_compact;
        decode::<super::Appended, _>(&answer.raft).map(Into::into)
    }

    async fn voted(
        &mut self,
        rpc: VoteRequest<Types>,
    ) -> Result<VoteResponse<Types>, RPCError<Types>> {
        let raft = encode(&rpc)?;
        let answer = self
            .replica()?
            .vote(Asked { r#for: None, raft })
            .await
            .map_err(unreachable)?;
        decode(&answer.into_inner().raft)
    }

    async fn sent_whole(
        &mut self,
        vote: VoteOf<Types>,
        snapshot: SnapshotOf<Types, Snapshot>,
        progress: Arc<Progress>,
    ) -> Result<SnapshotResponse<Types>, StreamingError<Types>> {
        let at = snapshot.meta.last_log_id.as_ref().map_or(0, |id| id.index);
        let raft = serde_json::to_vec(&(vote, snapshot.meta))
            .map_err(|error| StreamingError::Network(NetworkError::new(&error)))?;
        let state = match snapshot.snapshot {
            Snapshot::Version(state) => state,
            Snapshot::Received(_) => {
                return Err(StreamingError::Network(NetworkError::new(&Failed(
                    String::from("a store received is installed, never sent on"),
                ))));
            }
        };
        match self.restore_rows(&state, at, raft, progress).await {
            Err(status) if status.code() == tonic::Code::Unimplemented => Err(
                StreamingError::Network(NetworkError::new(&Failed(format!(
                    "the peer at {} takes no state row by row: its build is from before rules 5, and this one sends no state whole",
                    self.at
                )))),
            ),
            Err(status) => Err(StreamingError::Unreachable(Unreachable::new(&status))),
            Ok(answer) => restored(&answer.raft),
        }
    }
}

fn restored(raft: &[u8]) -> Result<SnapshotResponse<Types>, StreamingError<Types>> {
    serde_json::from_slice::<Result<SnapshotResponse<Types>, String>>(raft)
        .map_err(|error| StreamingError::Network(NetworkError::new(&error)))?
        .map_err(|error| StreamingError::Network(NetworkError::new(&Failed(error))))
}

/// The pieces a state is sent row by row in, made as the stream takes them:
/// the header, the rows in pieces of at most [`crate::state::PIECE_BYTES`],
/// and the trailer, with what the rows sum to.
pub(crate) fn pieces(
    state: Arc<crate::state::State>,
    header: RestoreHeader,
) -> tokio_stream::wrappers::ReceiverStream<RestorePiece> {
    let (send, pieces) = tokio::sync::mpsc::channel(2);
    let header = RestorePiece {
        piece: Some(Piece::Header(header)),
    };
    tokio::task::spawn_blocking(move || {
        if send.blocking_send(header).is_err() {
            return;
        }
        let mut summed = crate::state::Summed::new();
        let mut counts: std::collections::BTreeMap<&'static str, u64> =
            std::collections::BTreeMap::new();
        let mut rows = Vec::new();
        let mut bytes = 0usize;
        let sent = crate::state::each_row(&state, |kind, key, record| {
            summed.add(kind, &key, &record);
            *counts.entry(kind).or_default() += 1;
            bytes += kind.len() + key.len() + record.len();
            rows.push(RestoredRow {
                kind: kind.to_owned(),
                key,
                record,
            });
            if bytes < crate::state::PIECE_BYTES {
                return true;
            }
            bytes = 0;
            let piece = RestorePiece {
                piece: Some(Piece::Rows(RestoredRows {
                    rows: std::mem::take(&mut rows),
                })),
            };
            send.blocking_send(piece).is_ok()
        });
        if !sent {
            return;
        }
        if !rows.is_empty() {
            let piece = RestorePiece {
                piece: Some(Piece::Rows(RestoredRows { rows })),
            };
            if send.blocking_send(piece).is_err() {
                return;
            }
        }
        let trailer = RestoreTrailer {
            counts: counts
                .into_iter()
                .map(|(kind, rows)| RestoredCount {
                    kind: kind.to_owned(),
                    rows,
                })
                .collect(),
            sha256: summed.finish(),
        };
        let _ = send.blocking_send(RestorePiece {
            piece: Some(Piece::Trailer(trailer)),
        });
    });
    tokio_stream::wrappers::ReceiverStream::new(pieces)
}

impl Peer {
    /// Sends `state` row by row: the peer answers unimplemented when its
    /// build takes no state so.
    async fn restore_rows(
        &mut self,
        state: &Arc<crate::state::State>,
        at: u64,
        raft: Vec<u8>,
        progress: Arc<Progress>,
    ) -> Result<crate::proto::RestoreAnswer, tonic::Status> {
        let replica = self
            .replica
            .as_mut()
            .map_err(|why| tonic::Status::unavailable(why.clone()))?;
        let header = RestoreHeader {
            raft,
            at,
            rules: crate::rules_of(state),
        };
        let taken = tokio_stream::StreamExt::map(pieces(Arc::clone(state), header), move |piece| {
            progress.taken.fetch_add(1, Ordering::Relaxed);
            progress.bytes.fetch_add(
                u64::try_from(prost::Message::encoded_len(&piece)).unwrap_or(u64::MAX),
                Ordering::Relaxed,
            );
            if matches!(piece.piece, Some(Piece::Trailer(_))) {
                progress.whole.store(true, Ordering::Relaxed);
            }
            piece
        });
        replica
            .restore_rows(taken)
            .await
            .map(tonic::Response::into_inner)
    }
}

#[cfg(test)]
mod bounded_tests;

#[cfg(test)]
mod compact_tests;

#[cfg(test)]
mod restore_tests;

#[cfg(test)]
mod progress_tests;
