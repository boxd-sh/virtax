use openraft::async_runtime::watch::WatchReceiver;
use openraft::raft::{AppendEntriesRequest, VoteRequest};
use openraft::type_config::alias::{SnapshotMetaOf, SnapshotOf, VoteOf};
use serde::Serialize;
use tonic::{Request, Response, Status};

use crate::proto::restore_piece::Piece;
use crate::proto::{
    LearnAnswer, LearnRequest, RestoreAnswer, RestorePiece, RestoreRequest, VoteAnswer,
    VoteRequest as Asked, replica_server,
};
use std::path::PathBuf;
use std::sync::Arc;

use crate::heard::Heard;
use crate::raft::{Raft, Types};

pub struct Replica(Option<Raft>, Arc<Heard>, Option<Receiving>);

/// How long a node taking in a state sent row by row waits for its next
/// piece before it gives the state up, and with it the lock that holds the
/// next sender off: twice as long as a sender goes with none of its pieces
/// taken before it gives a send up itself. A sender still at work is never
/// cut; one whose host went without a word is, and a later leader's send
/// then goes through.
#[cfg(not(test))]
const NEXT_PIECE: std::time::Duration = virtax_program::WATCH_UNACKNOWLEDGED.saturating_mul(2);
#[cfg(test)]
pub(crate) const NEXT_PIECE: std::time::Duration = std::time::Duration::from_secs(2);

/// The next piece of a state sent row by row, waited for at most
/// [`NEXT_PIECE`].
async fn next_piece(pieces: &mut tonic::Streaming<RestorePiece>) -> Result<Option<Piece>, Status> {
    let next = tokio::time::timeout(NEXT_PIECE, pieces.message())
        .await
        .map_err(|_| {
            Status::deadline_exceeded(format!(
                "no piece of the state sent row by row came for {} s: it is given up",
                NEXT_PIECE.as_secs()
            ))
        })?;
    Ok(next?.and_then(|piece| piece.piece))
}

/// Where a state sent row by row is written, one at a time.
pub(crate) struct Receiving {
    at: PathBuf,
    one: tokio::sync::Mutex<()>,
}

impl Receiving {
    pub(crate) fn at(at: PathBuf) -> Self {
        Self {
            at,
            one: tokio::sync::Mutex::new(()),
        }
    }
}

impl Replica {
    pub(crate) fn new(raft: Option<Raft>, heard: Arc<Heard>, receiving: Option<Receiving>) -> Self {
        Self(raft, heard, receiving)
    }

    fn raft(&self) -> Result<&Raft, Status> {
        self.0
            .as_ref()
            .ok_or_else(|| Status::unimplemented("this node keeps no copy of the cluster's state"))
    }
}

fn read<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, Status> {
    serde_json::from_slice(bytes).map_err(|error| Status::invalid_argument(error.to_string()))
}

fn answer<T: Serialize, E: std::fmt::Display>(result: Result<T, E>) -> Result<Vec<u8>, Status> {
    serde_json::to_vec(&result.map_err(|error| error.to_string()))
        .map_err(|error| Status::internal(error.to_string()))
}

#[tonic::async_trait]
impl replica_server::Replica for Replica {
    async fn learn(&self, request: Request<LearnRequest>) -> Result<Response<LearnAnswer>, Status> {
        let raft = self.raft()?;
        let request = request.into_inner();
        let mut rpc: AppendEntriesRequest<Types> = read(&request.raft)?;
        if !request.entries.is_empty() {
            rpc.entries = request
                .entries
                .iter()
                .map(|entry| crate::raft::entry::decode(entry))
                .collect::<Result<_, _>>()
                .map_err(|error| Status::invalid_argument(error.to_string()))?;
        }
        let result = raft
            .append_entries(rpc)
            .await
            .map(crate::raft::Appended::from);
        if matches!(result, Ok(crate::raft::Appended::Done(_))) {
            self.1.now();
        }
        let at = raft
            .metrics()
            .borrow_watched()
            .last_applied
            .as_ref()
            .map_or(0, |id| id.index);
        Ok(Response::new(LearnAnswer {
            at,
            raft: answer(result)?,
            reads_compact: true,
        }))
    }

    /// A state sent whole: a node that keeps no copy of the state answers
    /// unimplemented first, as every build does, and one that keeps it
    /// refuses it, since it takes the state row by row only. A leader of
    /// 0.1.7 to 0.1.9 sends rows first, and takes either answer to the whole
    /// as a peer it cannot reach yet.
    async fn restore(
        &self,
        _request: Request<RestoreRequest>,
    ) -> Result<Response<RestoreAnswer>, Status> {
        self.raft()?;
        Err(Status::failed_precondition(
            "this node's build takes the state row by row only: a state sent whole comes from a build before rules 5, which this cluster no longer runs",
        ))
    }

    async fn restore_rows(
        &self,
        request: Request<tonic::Streaming<RestorePiece>>,
    ) -> Result<Response<RestoreAnswer>, Status> {
        let raft = self.raft()?;
        let receiving = self
            .2
            .as_ref()
            .ok_or_else(|| Status::unimplemented("this node takes no state row by row"))?;
        let mut pieces = request.into_inner();
        let Some(Piece::Header(header)) = next_piece(&mut pieces).await? else {
            return Err(Status::invalid_argument(
                "a state sent row by row starts with its header",
            ));
        };
        if !crate::rules::fifth_number(header.rules) {
            return Err(Status::invalid_argument(format!(
                "a state at rules {} is sent whole, not row by row",
                header.rules
            )));
        }
        let (vote, meta): (VoteOf<Types>, SnapshotMetaOf<Types>) = read(&header.raft)?;
        let _one = receiving.one.lock().await;
        let failed = |error: std::io::Error| Status::internal(error.to_string());
        let mut store = crate::state::Keeper::receive(&receiving.at).map_err(failed)?;
        loop {
            match next_piece(&mut pieces).await? {
                Some(Piece::Rows(rows)) => store
                    .rows(
                        rows.rows
                            .into_iter()
                            .map(|row| (row.kind, row.key, row.record)),
                    )
                    .map_err(failed)?,
                Some(Piece::Trailer(trailer)) => {
                    let counts = trailer
                        .counts
                        .into_iter()
                        .map(|count| (count.kind, count.rows))
                        .collect();
                    let at = crate::state::KeptAt {
                        applied: meta.last_log_id,
                        membership: meta.last_membership.clone(),
                    };
                    store
                        .finish(&at, &counts, &trailer.sha256)
                        .map_err(failed)?;
                    break;
                }
                Some(Piece::Header(_)) => {
                    return Err(Status::invalid_argument(
                        "a state sent row by row has one header",
                    ));
                }
                None => {
                    return Err(Status::invalid_argument(
                        "a state sent row by row ended before its trailer",
                    ));
                }
            }
        }
        let snapshot = SnapshotOf::<Types, crate::raft::Snapshot> {
            meta,
            snapshot: crate::raft::Snapshot::Received(receiving.at.clone()),
        };
        let result = raft.install_full_snapshot(vote, snapshot).await;
        Ok(Response::new(RestoreAnswer {
            at: header.at,
            raft: answer(result)?,
        }))
    }

    async fn vote(&self, request: Request<Asked>) -> Result<Response<VoteAnswer>, Status> {
        let raft = self.raft()?;
        let rpc: VoteRequest<Types> = read(&request.into_inner().raft)?;
        let asked = rpc.vote;
        let result = raft.vote(rpc).await;
        let granted = result
            .as_ref()
            .is_ok_and(|answer| answer.is_granted_to(&asked));
        Ok(Response::new(VoteAnswer {
            granted,
            raft: answer(result)?,
        }))
    }
}

#[cfg(test)]
mod wire_tests;
