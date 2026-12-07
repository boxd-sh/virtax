use std::collections::VecDeque;
use std::sync::{Arc, LazyLock, Mutex};

use opentelemetry::metrics::Counter;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use virtax_cluster::repository::{Following, Repository};
use virtax_cluster::{Agreed, Cluster, MachineEvent, Position};
use virtax_control_api::cluster::event::What;
use virtax_control_api::cluster::{
    Event, LeaderElected, MachineCalledOff, MachineCreated, MachineMoved, MachinePhase,
    MachineRemoved, machine_called_off,
};
use virtax_program::telemetry::metrics::control as metric_names;

use crate::api::now;

const KEPT: usize = 50_000;

#[derive(Default)]
struct Kept {
    events: VecDeque<(u64, Event)>,
    upto: u64,
    next: u64,
}

pub struct Log {
    kept: Mutex<Kept>,
    latest: watch::Sender<u64>,
}

impl Default for Log {
    fn default() -> Self {
        Self {
            kept: Mutex::default(),
            latest: watch::Sender::new(0),
        }
    }
}

impl Log {
    pub fn first(&self, after: Option<u64>) -> u64 {
        let Ok(kept) = self.kept.lock() else {
            return 0;
        };
        match after {
            None => kept.next,
            Some(after) => kept
                .events
                .iter()
                .find(|(_, event)| after == 0 || event.at > after)
                .map_or(kept.next, |(sequence, _)| *sequence),
        }
    }

    pub fn since(&self, from: u64) -> (Vec<Event>, u64) {
        let Ok(kept) = self.kept.lock() else {
            return (Vec::new(), from);
        };
        let start = kept
            .events
            .partition_point(|(sequence, _)| *sequence < from);
        let events = kept
            .events
            .range(start..)
            .map(|(_, event)| event.clone())
            .collect();
        (events, kept.next.max(from))
    }

    /// The position the log has recorded up to, for tests.
    #[cfg(test)]
    fn upto(&self) -> u64 {
        self.kept.lock().map_or(0, |kept| kept.upto)
    }

    pub fn watch(&self) -> watch::Receiver<u64> {
        self.latest.subscribe()
    }

    fn add(&self, at: Option<u64>, events: Vec<Event>) {
        let next = match self.kept.lock() {
            Ok(mut kept) => {
                for mut event in events {
                    if at.is_none() {
                        event.at = kept.upto;
                    }
                    let sequence = kept.next;
                    kept.events.push_back((sequence, event));
                    kept.next += 1;
                }
                let over = kept.events.len().saturating_sub(KEPT);
                kept.events.drain(..over);
                if let Some(at) = at {
                    kept.upto = at;
                }
                kept.next
            }
            Err(_) => return,
        };
        self.latest.send_replace(next);
    }

    pub async fn leaders(self: Arc<Self>, cluster: Arc<Cluster>, stop: CancellationToken) {
        let mut leading = cluster.leading();
        let mut told = None;
        loop {
            let leader = *leading.borrow_and_update();
            if leader.is_some() && leader != told {
                told = leader;
                if let Some(control) = leader.and_then(|id| cluster.control_of(id)) {
                    self.add(
                        None,
                        vec![Event {
                            at: 0,
                            time: Some(now()),
                            what: Some(What::LeaderElected(LeaderElected {
                                node: control.name.to_string(),
                            })),
                        }],
                    );
                }
            }
            tokio::select! {
                () = stop.cancelled() => return,
                changed = leading.changed() => if changed.is_err() { return },
            }
        }
    }

    /// Records what happens in the cluster as this node applies it: what
    /// each change did to machines, at that change's position, from the
    /// agreed changes; everything else by comparing the state before and
    /// after each stretch this node moved on by, at the stretch's last
    /// position, after that stretch's machines.
    pub async fn record(self: Arc<Self>, repository: Arc<Repository>, stop: CancellationToken) {
        let Some(mut changes) = repository.subscribe() else {
            return;
        };
        let (mut position, mut before) = repository.agreed();
        self.add(Some(position.0), Vec::new());
        let mut ahead = None;
        loop {
            let found = tokio::select! {
                () = stop.cancelled() => return,
                found = repository.following(position) => found,
            };
            let Some(to) = found else {
                return;
            };
            let told = tokio::select! {
                () = stop.cancelled() => return,
                told = told_apart(&mut changes, &mut ahead, position, &to) => told,
            };
            let events = stretch(position, &before, &to, told);
            self.add(Some(to.at.0), events);
            position = to.at;
            before = Arc::clone(&to.state);
        }
    }
}

static MERGED: LazyLock<Counter<u64>> = LazyLock::new(|| {
    opentelemetry::global::meter("virtax-control")
        .u64_counter(metric_names::EVENTS_MERGED)
        .with_unit("{stretch}")
        .build()
});

/// What the agreed changes after `after` up to the state `to` did to
/// machines, change by change, each at its own position; `None` when this
/// node could not follow each of them: it fell behind the agreed changes, it
/// was handed the state whole within the stretch, or it no longer follows.
/// A change that belongs to a later state is kept in `ahead` for it.
async fn told_apart(
    changes: &mut broadcast::Receiver<Agreed>,
    ahead: &mut Option<Agreed>,
    after: Position,
    to: &Following,
) -> Option<Vec<(Position, MachineEvent)>> {
    let mut whole = to.since <= after;
    let mut told = Vec::new();
    if to.told > after {
        loop {
            let next = match ahead.take() {
                Some(agreed) => Ok(agreed),
                None => changes.recv().await,
            };
            match next {
                Ok(agreed) if agreed.at <= after => {}
                Ok(agreed) if agreed.at > to.at => {
                    *ahead = Some(agreed);
                    break;
                }
                Ok(agreed) => {
                    let reached = agreed.at >= to.told;
                    told.extend(agreed.machines.into_iter().map(|event| (agreed.at, event)));
                    if reached {
                        break;
                    }
                }
                Err(RecvError::Lagged(_)) => whole = false,
                Err(RecvError::Closed) => {
                    whole = false;
                    break;
                }
            }
        }
    }
    whole.then_some(told)
}

/// Whether an event is one that each change tells of itself, about a
/// machine, rather than one the comparison of states tells.
fn told_by_change(what: &What) -> bool {
    matches!(
        what,
        What::MachineCreated(_)
            | What::MachinePhase(_)
            | What::MachineMoved(_)
            | What::MachineCalledOff(_)
            | What::MachineRemoved(_)
    )
}

fn what_of(event: MachineEvent) -> What {
    match event {
        MachineEvent::Created { machine } => What::MachineCreated(MachineCreated { machine }),
        MachineEvent::Phase { machine, from, to } => {
            What::MachinePhase(MachinePhase { machine, from, to })
        }
        MachineEvent::Moved { machine, from, to } => {
            What::MachineMoved(MachineMoved { machine, from, to })
        }
        MachineEvent::CalledOff {
            machine,
            doing,
            why,
        } => {
            let doing = match virtax_cluster::proto::Doing::try_from(doing)
                .unwrap_or(virtax_cluster::proto::Doing::Move)
            {
                virtax_cluster::proto::Doing::Move => machine_called_off::Doing::Move,
                virtax_cluster::proto::Doing::Hibernation => machine_called_off::Doing::Hibernation,
                virtax_cluster::proto::Doing::Start => machine_called_off::Doing::Start,
            };
            What::MachineCalledOff(MachineCalledOff {
                machine,
                doing: doing.into(),
                why,
            })
        }
        MachineEvent::Removed { machine } => What::MachineRemoved(MachineRemoved { machine }),
    }
}

/// The events of the stretch after `after` up to the state `to`: what each
/// change did to machines at its own position, as `told` says; when this
/// node could not follow each change, what happened to machines in the
/// stretch from the comparison instead, together at the stretch's last
/// position, with a warning and a count; then everything else the
/// comparison of `before` and `to` tells, at the stretch's last position.
fn stretch(
    after: Position,
    before: &virtax_cluster::proto::State,
    to: &Following,
    told: Option<Vec<(Position, MachineEvent)>>,
) -> Vec<Event> {
    let time = now();
    let at = |at: Position, what: What| Event {
        at: at.0,
        time: Some(time),
        what: Some(what),
    };
    let (machines, rest): (Vec<What>, Vec<What>) = crate::cluster::differences(before, &to.state)
        .into_iter()
        .partition(told_by_change);
    let mut events: Vec<Event> = match told {
        Some(told) => told
            .into_iter()
            .map(|(position, event)| at(position, what_of(event)))
            .collect(),
        None => {
            tracing::warn!(
                from = after.0,
                to = to.at.0,
                "this node could not follow each change of a stretch: what happened to machines in it is told together, at its last change"
            );
            MERGED.add(1, &[]);
            machines.into_iter().map(|what| at(to.at, what)).collect()
        }
    };
    events.extend(rest.into_iter().map(|what| at(to.at, what)));
    events
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod told_tests;
