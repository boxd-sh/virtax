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
    overrides: Mutex<Overrides>,
    merged: Mutex<Option<Merged>>,
    light: Mutex<Option<Merged>>,
}

#[derive(Default)]
struct Overrides {
    changes: Vec<Change>,
    generation: u64,
    /// Moves only with a change that is not of the pool: see
    /// [`Repository::merged_light`].
    light_generation: u64,
}

/// Whether `change` is one of the pool's: a place granted or given back.
/// Those come by the thousand under load, and nothing that reads the light
/// view needs this node's own that are not agreed yet.
fn of_the_pool(change: &Change) -> bool {
    matches!(
        &change.change,
        Some(crate::proto::change::Change::Reported(
            crate::proto::Reported {
                reported: Some(
                    crate::proto::reported::Reported::Granted(_)
                        | crate::proto::reported::Reported::GivenBack(_)
                ),
                ..
            }
        ))
    )
}

/// The agreed state with this node's own changes on top, as last made, and
/// what it was made from.
struct Merged {
    agreed: Arc<State>,
    generation: u64,
    state: Arc<State>,
}

impl Repository {
    pub(crate) fn new(shared: Option<Arc<Shared>>) -> Self {
        Self {
            shared,
            overrides: Mutex::new(Overrides::default()),
            merged: Mutex::new(None),
            light: Mutex::new(None),
        }
    }

    pub fn register(&self, change: Change) {
        if let Ok(mut overrides) = self.overrides.lock() {
            if !of_the_pool(&change) {
                overrides.light_generation += 1;
            }
            overrides.changes.push(change);
            overrides.generation += 1;
        }
    }

    pub fn forget(&self, change: &Change) {
        if let Ok(mut overrides) = self.overrides.lock()
            && let Some(at) = overrides
                .changes
                .iter()
                .position(|registered| registered == change)
        {
            overrides.changes.remove(at);
            overrides.generation += 1;
            if !of_the_pool(change) {
                overrides.light_generation += 1;
            }
        }
    }

    /// How many of this node's own changes are on their way.
    pub fn pending(&self) -> usize {
        self.overrides
            .lock()
            .map_or(0, |overrides| overrides.changes.len())
    }

    /// Waits until this node's copy of the state has stopped and is kept, for
    /// at most `patience`; at once on a node that keeps no copy.
    pub async fn stopped(&self, patience: std::time::Duration) -> bool {
        match &self.shared {
            Some(shared) => shared.stopped(patience).await,
            None => true,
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

    /// The agreed state with this node's own changes on top; see
    /// [`Repository::merged`].
    pub fn state(&self) -> State {
        State::clone(&self.merged())
    }

    /// The agreed state with this node's own changes on top, made once for
    /// each agreed state and each change of this node's own and shared by every
    /// caller until either moves on. The changes and the agreed state are read
    /// together under the changes' lock, changes first.
    pub fn merged(&self) -> Arc<State> {
        let mut merged = self
            .merged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (generation, changes, agreed) = {
            let overrides = self
                .overrides
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (_, agreed) = self.agreed();
            if let Some(made) = merged.as_ref()
                && Arc::ptr_eq(&made.agreed, &agreed)
                && made.generation == overrides.generation
            {
                return Arc::clone(&made.state);
            }
            (overrides.generation, overrides.changes.clone(), agreed)
        };
        let state = match changes.is_empty() {
            true => Arc::clone(&agreed),
            false => Arc::new(merge(|| changes, || Arc::clone(&agreed))),
        };
        *merged = Some(Merged {
            agreed,
            generation,
            state: Arc::clone(&state),
        });
        state
    }

    /// The agreed state with this node's own changes on top, except the
    /// pool's that are not agreed yet: made once for each agreed state and
    /// each change of this node's own that is not of the pool, so the places
    /// it grants and gives back, however many, neither make it again nor are
    /// replayed into it. What reads it sees those only once they are agreed.
    pub fn merged_light(&self) -> Arc<State> {
        let mut light = self
            .light
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (generation, changes, agreed) = {
            let overrides = self
                .overrides
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (_, agreed) = self.agreed();
            if let Some(made) = light.as_ref()
                && Arc::ptr_eq(&made.agreed, &agreed)
                && made.generation == overrides.light_generation
            {
                return Arc::clone(&made.state);
            }
            let changes: Vec<Change> = overrides
                .changes
                .iter()
                .filter(|change| !of_the_pool(change))
                .cloned()
                .collect();
            (overrides.light_generation, changes, agreed)
        };
        let state = match changes.is_empty() {
            true => Arc::clone(&agreed),
            false => Arc::new(merge(|| changes, || Arc::clone(&agreed))),
        };
        *light = Some(Merged {
            agreed,
            generation,
            state: Arc::clone(&state),
        });
        state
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
fn merge(overrides: impl FnOnce() -> Vec<Change>, agreed: impl FnOnce() -> Arc<State>) -> State {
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
                        also: Vec::new(),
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
        let state = merge(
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

#[cfg(test)]
mod light_tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::proto;
    use crate::raft::Shared;

    const SEGMENT: u64 = 64 << 20;

    fn report(reported: proto::reported::Reported) -> Change {
        Change {
            change: Some(proto::change::Change::Reported(proto::Reported {
                reported: Some(reported),
                ..Default::default()
            })),
        }
    }

    fn granted(at: u64) -> Change {
        report(proto::reported::Reported::Granted(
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
                also: Vec::new(),
            },
        ))
    }

    fn given_back(at: u64) -> Change {
        report(proto::reported::Reported::GivenBack(
            proto::reported::GivenBack {
                layer: Some(proto::StoredLayerName {
                    name: Some(proto::stored_layer_name::Name::Disk("lyr_0".into())),
                }),
                segments: vec![proto::SegmentAt {
                    on: "pool".into(),
                    at,
                }],
                node: "worker-0".into(),
            },
        ))
    }

    fn transition(machine: &str) -> Change {
        report(proto::reported::Reported::Transition(proto::Transition {
            machine: machine.into(),
            to: virtax_machine::proto::Phase::Running.into(),
            on: "worker-0".into(),
        }))
    }

    /// A cluster's state with `segments` places of the pool held.
    fn holding(segments: u64) -> Repository {
        let state = State {
            segments: (0..segments)
                .map(|index| proto::Segment {
                    on: "pool".into(),
                    at: index * SEGMENT,
                    r#use: Some(proto::segment::Use::Held(proto::segment::Held {
                        by: "worker-0".into(),
                        layer: Some(proto::StoredLayerName {
                            name: Some(proto::stored_layer_name::Name::Disk(format!(
                                "lyr_{}",
                                index % 500
                            ))),
                        }),
                    })),
                })
                .collect(),
            ..Default::default()
        };
        Repository::new(Some(Arc::new(Shared::holding(state))))
    }

    #[test]
    fn a_pending_grant_or_give_back_neither_makes_the_light_view_again_nor_is_in_it() {
        let repository = holding(4);
        let first = repository.merged_light();
        repository.register(granted(100 * SEGMENT));
        repository.register(given_back(0));
        let light = repository.merged_light();
        assert!(
            Arc::ptr_eq(&first, &light),
            "the light view is the one made before"
        );
        let merged = repository.merged();
        let held = |state: &State, at: u64| {
            state.segments.iter().any(|segment| {
                segment.at == at && matches!(segment.r#use, Some(proto::segment::Use::Held(_)))
            })
        };
        assert!(!held(&merged, 0), "the full view has the give-back");
        assert!(
            held(&light, 0),
            "a give-back on its way keeps its place held in the light view until it is agreed"
        );
        assert!(
            !held(&light, 100 * SEGMENT),
            "a grant on its way is not in the light view"
        );
        repository.register(transition("mch_a"));
        assert!(
            !Arc::ptr_eq(&first, &repository.merged_light()),
            "a change that is not of the pool makes it again"
        );
        repository.forget(&granted(100 * SEGMENT));
        let after = repository.merged_light();
        assert!(Arc::ptr_eq(&after, &repository.merged_light()));
        repository.forget(&given_back(0));
        assert!(
            Arc::ptr_eq(&after, &repository.merged_light()),
            "forgetting what is of the pool does not make it again"
        );
    }

    fn build(repository: &Repository, round: usize) -> Duration {
        repository.register(transition(&format!("mch_{round}")));
        let started = Instant::now();
        drop(repository.merged_light());
        started.elapsed()
    }

    #[test]
    fn the_light_view_costs_the_same_however_many_of_the_pool_s_reports_are_pending() {
        const SEGMENTS: u64 = 22_000;
        const PENDING: u64 = 5_000;
        let repository = holding(SEGMENTS);
        let quiet: Duration = (0..5)
            .map(|round| build(&repository, round))
            .min()
            .unwrap_or_default();
        for index in 0..PENDING {
            repository.register(granted((SEGMENTS + index) * SEGMENT));
        }
        let busy: Duration = (5..10)
            .map(|round| build(&repository, round))
            .min()
            .unwrap_or_default();
        println!(
            "virtax-try: the light view at {SEGMENTS} segments: {quiet:?} with no grant pending, {busy:?} with {PENDING}"
        );
        assert!(
            busy < quiet * 3 + Duration::from_millis(5),
            "{PENDING} pending grants made the light view cost {busy:?}, against {quiet:?} with none"
        );
    }
}
