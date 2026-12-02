use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use tokio::sync::broadcast;
use tokio_stream::Stream;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;

use crate::proto::{Change, State};
use crate::raft::Shared;
use crate::{Agreed, Position, apply};

pub struct Repository {
    shared: Option<Arc<Shared>>,
    overrides: Mutex<Vec<Change>>,
}

impl Repository {
    pub(crate) fn new(shared: Option<Arc<Shared>>) -> Self {
        Self {
            shared,
            overrides: Mutex::new(Vec::new()),
        }
    }

    pub fn register(&self, change: Change) {
        if let Ok(mut overrides) = self.overrides.lock() {
            overrides.push(change);
        }
    }

    pub fn forget(&self, change: &Change) {
        if let Ok(mut overrides) = self.overrides.lock() {
            overrides.retain(|registered| registered != change);
        }
    }

    pub fn agreed(&self) -> (Position, Arc<State>) {
        self.shared.as_ref().map_or_else(
            || (Position(0), Arc::new(State::default())),
            |shared| {
                let current = shared.current();
                (current.at, current.state)
            },
        )
    }

    /// The agreed state with this node's own changes on top. The changes are
    /// copied and the agreed state read under the changes' lock, changes first:
    /// a change is forgotten only once it is agreed, so what is read holds it
    /// in one or the other, never in neither.
    pub fn state(&self) -> State {
        let (overrides, agreed) = {
            let held = self
                .overrides
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (held.clone(), self.agreed().1)
        };
        merged(|| overrides, || agreed)
    }

    pub async fn reached(&self, at: Position) {
        if let Some(shared) = &self.shared {
            let mut watch = shared.watch();
            let _ = watch.wait_for(|current| current.at >= at).await;
        }
    }

    pub fn changes(&self) -> Changes {
        Changes(
            self.shared
                .as_ref()
                .map(|shared| BroadcastStream::new(shared.agreed())),
        )
    }

    pub fn subscribe(&self) -> Option<broadcast::Receiver<Agreed>> {
        self.shared.as_ref().map(|shared| shared.agreed())
    }

    /// Follows this node's copy of the agreed state: it moves on with every
    /// change applied and with every snapshot installed, which no agreed
    /// change announces. `None` on a node that keeps no copy.
    pub fn moves(&self) -> Option<Moves> {
        self.shared.as_ref().map(|shared| Moves(shared.watch()))
    }
}

/// This node's copy of the agreed state moving on; see [`Repository::moves`].
pub struct Moves(tokio::sync::watch::Receiver<crate::raft::Current>);

impl Moves {
    /// Waits until the copy has moved on since it was last looked at, and
    /// says where it is now; `None` once the node is gone.
    pub async fn moved(&mut self) -> Option<Position> {
        self.0.changed().await.ok()?;
        Some(self.0.borrow_and_update().at)
    }
}

pub struct Changes(Option<BroadcastStream<Agreed>>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("this node fell behind by {0} changes; read the state again")]
pub struct Behind(pub u64);

impl Stream for Changes {
    type Item = Result<Agreed, Behind>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match &mut self.0 {
            None => Poll::Pending,
            Some(stream) => Pin::new(stream).poll_next(context).map(|next| {
                next.map(|item| {
                    item.map_err(|BroadcastStreamRecvError::Lagged(missed)| Behind(missed))
                })
            }),
        }
    }
}

impl Repository {
    pub async fn until<T>(&self, mut found: impl FnMut(&State) -> Option<T>) -> Option<T> {
        let shared = self.shared.as_ref()?;
        let mut watch = shared.watch();
        loop {
            if let Some(found) = found(&watch.borrow_and_update().state) {
                return Some(found);
            }
            watch.changed().await.ok()?;
        }
    }
}

/// The agreed state with `overrides` on top, reading the overrides first: a
/// change leaves them only once it is agreed, so what is read holds every
/// change in one or the other.
fn merged(overrides: impl FnOnce() -> Vec<Change>, agreed: impl FnOnce() -> Arc<State>) -> State {
    let overrides = overrides();
    let agreed = agreed();
    let mut state = State::clone(&agreed);
    for change in overrides {
        let _ = apply::apply(&mut state, change);
    }
    state
}

#[cfg(test)]
mod merged_tests {
    use std::cell::Cell;

    use super::*;
    use crate::proto;

    fn granted(at: u64) -> Change {
        Change {
            change: Some(proto::change::Change::Reported(proto::Reported {
                reported: Some(proto::reported::Reported::Granted(
                    proto::reported::Granted {
                        granted: Some(proto::Segment {
                            on: "pool".into(),
                            at,
                            r#use: None,
                        }),
                        to: Some(proto::StoredLayerName {
                            name: Some(proto::stored_layer_name::Name::Disk("lyr_live".into())),
                        }),
                        by: "worker-0".into(),
                    },
                )),
                ..Default::default()
            })),
        }
    }

    fn holds(state: &State, at: u64) -> bool {
        state.segments.iter().any(|segment| {
            segment.on == "pool"
                && segment.at == at
                && matches!(segment.r#use, Some(proto::segment::Use::Held(_)))
        })
    }

    #[test]
    fn a_report_agreed_and_forgotten_between_the_two_reads_is_still_held() {
        let mut before = State::default();
        before.volumes.push(proto::Volume {
            name: "dsk_a".into(),
            size: 1 << 30,
            chain: vec![proto::ChainLayer {
                layer: "lyr_live".into(),
                is: proto::chain_layer::Is::Live.into(),
            }],
            ..Default::default()
        });
        let mut after = before.clone();
        let before = Arc::new(before);
        let applied = apply::apply(&mut after, granted(7));
        assert!(matches!(applied, apply::Outcome::Done(_)), "{applied:?}");
        let after = Arc::new(after);
        // The report is agreed and forgotten the moment the first of the two
        // reads is done, whichever it is.
        let moved = Cell::new(false);
        let read = || moved.replace(true);
        let state = merged(
            || match read() {
                false => vec![granted(7)],
                true => Vec::new(),
            },
            || match read() {
                false => Arc::clone(&before),
                true => Arc::clone(&after),
            },
        );
        assert!(
            holds(&state, 7),
            "the place is held, in one or the other: {:?} after {:?}",
            state.segments,
            after.segments
        );
    }
}
