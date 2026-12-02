use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

use openraft::storage::{EntryResponder, RaftStateMachine};
use openraft::type_config::alias::{LogIdOf, SnapshotMetaOf, SnapshotOf, StoredMembershipOf};
use openraft::{EntryPayload, RaftSnapshotBuilder};
use prost::Message;
use rusqlite::{Connection, OptionalExtension, params};
use tokio::sync::{broadcast, watch};
use tokio_stream::StreamExt;

use super::{Applied, Types, io};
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
}

struct Kept {
    applied: Option<LogIdOf<Types>>,
    membership: StoredMembershipOf<Types>,
    state: State,
}

pub struct Machine {
    connection: Arc<Mutex<Connection>>,
    kept: Kept,
    shared: Arc<Shared>,
}

impl Machine {
    pub fn open(at: &Path) -> io::Result<Self> {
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
        let kept = match row {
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
        let (current, _) = watch::channel(Current {
            at: Position(kept.applied.as_ref().map_or(0, |id| id.index)),
            state: Arc::new(kept.state.clone()),
        });
        let (agreed, _) = broadcast::channel(4096);
        Ok(Self {
            connection: Arc::new(Mutex::new(connection)),
            kept,
            shared: Arc::new(Shared { current, agreed }),
        })
    }

    pub fn shared(&self) -> Arc<Shared> {
        Arc::clone(&self.shared)
    }

    fn keep(&self) -> io::Result<()> {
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
        Ok(())
    }

    fn publish(&self) {
        self.shared.current.send_replace(Current {
            at: Position(self.kept.applied.as_ref().map_or(0, |id| id.index)),
            state: Arc::new(self.kept.state.clone()),
        });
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
            let outcome = match entry.payload {
                EntryPayload::Blank => None,
                EntryPayload::Membership(membership) => {
                    self.kept.membership =
                        StoredMembershipOf::<Types>::new(Some(entry.log_id), membership);
                    None
                }
                EntryPayload::Normal(proposal) => {
                    let change = Change::decode(proposal.change.as_slice()).map_err(io)?;
                    let outcome = apply::apply(&mut self.kept.state, change.clone());
                    agreed.push(Agreed {
                        change,
                        at: Position(at),
                        trace: proposal.trace.map(Into::into),
                    });
                    Some(outcome)
                }
            };
            self.kept.applied = Some(entry.log_id);
            if let Some(responder) = responder {
                answers.push((responder, Applied { at, outcome }));
            }
        }
        self.keep()?;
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
        Ok(self.kept.applied.is_some().then(|| self.snapshot()))
    }
}
