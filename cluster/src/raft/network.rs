use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use openraft::error::{NetworkError, RPCError, ReplicationClosed, StreamingError, Unreachable};
use openraft::network::{RPCOption, RaftNetworkFactory};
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

#[derive(Clone)]
pub struct Network {
    proof: NodeProof,
    /// The rules of the state this node has applied: from rules 3 on,
    /// entries are sent compact to a peer that reads them.
    rules: Arc<AtomicU32>,
}

impl Network {
    pub fn new(proof: NodeProof) -> Self {
        Self {
            proof,
            rules: Arc::new(AtomicU32::new(0)),
        }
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
}

impl RaftNetworkFactory<Types> for Network {
    type Network = Peer;

    async fn new_client(&mut self, _target: u64, node: &BasicNode) -> Peer {
        Peer {
            replica: virtax_program::tcp_channel(&node.addr, ports::REPLICA)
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

    async fn append_entries(
        &mut self,
        rpc: AppendEntriesRequest<Types>,
        _option: RPCOption,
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
        let entries = match compact {
            true => std::mem::take(&mut rpc.entries)
                .iter()
                .map(|entry| super::entry::encode(entry, true))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| RPCError::Network(NetworkError::new(&error)))?,
            false => Vec::new(),
        };
        let raft = encode(&rpc)?;
        let answer = self
            .replica()?
            .learn(LearnRequest {
                changes: Vec::new(),
                raft,
                entries,
            })
            .await
            .map_err(unreachable)?
            .into_inner();
        self.reads_compact = answer.reads_compact;
        decode::<super::Appended, _>(&answer.raft).map(Into::into)
    }

    async fn vote(
        &mut self,
        rpc: VoteRequest<Types>,
        _option: RPCOption,
    ) -> Result<VoteResponse<Types>, RPCError<Types>> {
        let raft = encode(&rpc)?;
        let answer = self
            .replica()?
            .vote(Asked { r#for: None, raft })
            .await
            .map_err(unreachable)?;
        decode(&answer.into_inner().raft)
    }

    async fn full_snapshot(
        &mut self,
        vote: VoteOf<Types>,
        snapshot: SnapshotOf<Types, Snapshot>,
        _cancel: impl Future<Output = ReplicationClosed> + openraft::OptionalSend + 'static,
        _option: RPCOption,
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
        match self.restore_rows(&state, at, raft).await {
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
fn pieces(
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
        replica
            .restore_rows(pieces(Arc::clone(state), header))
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
