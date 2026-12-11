use std::collections::BTreeMap;
use std::time::Duration;

use tokio::sync::Mutex;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use virtax_cluster::Agreed;
use virtax_cluster::proto as cluster;
use virtax_program::TraceContext;

use crate::names::{MachineId, PointId, VolumeName};

const HEARD_WITHIN: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Subject {
    Machine(MachineId),
    Disk(VolumeName),
    Point(PointId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Triggered {
    pub at: u64,
    pub trace: Option<TraceContext>,
}

pub struct Triggers(Mutex<Heard>);

struct Heard {
    agreed: virtax_cluster::agreed::Receiver,
    latest: u64,
    waited: u64,
    by: BTreeMap<Subject, Triggered>,
}

impl Heard {
    fn record(&mut self, agreed: Agreed) {
        self.latest = agreed.at.0;
        for subject in subjects(&agreed.change) {
            self.by.insert(
                subject,
                Triggered {
                    at: agreed.at.0,
                    trace: agreed.trace.clone(),
                },
            );
        }
    }

    fn drain(&mut self) {
        loop {
            match self.agreed.try_recv() {
                Ok(agreed) => self.record(agreed),
                Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Empty | TryRecvError::Closed) => return,
            }
        }
    }

    async fn through(&mut self, at: u64) {
        self.drain();
        if self.latest >= at || self.waited >= at {
            return;
        }
        self.waited = at;
        let _ = tokio::time::timeout(HEARD_WITHIN, async {
            while self.latest < at {
                match self.agreed.recv().await {
                    Ok(agreed) => self.record(agreed),
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return,
                }
            }
        })
        .await;
    }
}

impl Triggers {
    pub fn new(agreed: virtax_cluster::agreed::Receiver) -> Self {
        Self(Mutex::new(Heard {
            agreed,
            latest: 0,
            waited: 0,
            by: BTreeMap::new(),
        }))
    }

    pub async fn take(&self, subject: &Subject, through: u64) -> Option<Triggered> {
        let mut heard = self.0.lock().await;
        heard.through(through).await;
        match heard.by.get(subject) {
            Some(triggered) if triggered.at <= through => heard.by.remove(subject),
            Some(_) | None => None,
        }
    }

    pub async fn keep(&self, through: u64, relevant: &(dyn Fn(&Subject) -> bool + Sync)) {
        let mut heard = self.0.lock().await;
        heard.drain();
        heard
            .by
            .retain(|subject, triggered| triggered.at > through || relevant(subject));
    }

    #[cfg(test)]
    async fn held(&self) -> usize {
        self.0.lock().await.by.len()
    }
}

fn subjects(change: &cluster::Change) -> Vec<Subject> {
    use cluster::change::Change as C;
    let machine = |id: &str| (!id.is_empty()).then(|| Subject::Machine(MachineId::from(id)));
    let disk = |id: &str| (!id.is_empty()).then(|| Subject::Disk(VolumeName::from(id)));
    let point = |id: &str| (!id.is_empty()).then(|| Subject::Point(PointId::from(id)));
    let Some(kind) = &change.change else {
        return Vec::new();
    };
    let found = match kind {
        C::CreateDisk(c) => vec![disk(&c.id)],
        C::DiskFromImage(c) => vec![disk(&c.id)],
        C::DiskFromUrl(c) => vec![disk(&c.id)],
        C::CopyDisk(c) => vec![disk(&c.id)],
        C::CreateMachine(c) => vec![machine(&c.id)],
        C::RemoveMachine(c) => vec![machine(&c.machine)],
        C::StartMachine(c) => vec![machine(&c.machine)],
        C::StopMachine(c) => vec![machine(&c.machine)],
        C::PauseMachine(c) => vec![machine(&c.machine)],
        C::ResumeMachine(c) => vec![machine(&c.machine)],
        C::HibernateMachine(c) => vec![machine(&c.machine)],
        C::WakeMachine(c) => vec![machine(&c.machine)],
        C::MoveMachine(c) => vec![machine(&c.machine)],
        C::ResizeMachine(c) => vec![machine(&c.machine)],
        C::PlugDevice(c) => vec![machine(&c.machine)],
        C::UnplugDevice(c) => vec![machine(&c.machine)],
        C::SetEgress(c) => vec![machine(&c.machine)],
        C::SetEnvironment(c) => vec![machine(&c.machine)],
        C::SetServices(c) => vec![machine(&c.machine)],
        C::CaptureMachine(c) => vec![machine(&c.machine), point(&c.point)],
        _ => Vec::new(),
    };
    found.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use virtax_cluster::Position;

    use super::*;

    fn traced(n: u8) -> Option<TraceContext> {
        Some(TraceContext {
            traceparent: format!("00-{:032x}-{:016x}-01", n, n),
            tracestate: None,
        })
    }

    fn started(machine: &str, at: u64, trace: Option<TraceContext>) -> Agreed {
        Agreed {
            change: cluster::Change {
                change: Some(cluster::change::Change::StartMachine(
                    cluster::StartMachine {
                        machine: machine.to_owned(),
                        ..Default::default()
                    },
                )),
            },
            at: Position(at),
            trace,
        }
    }

    fn other(at: u64) -> Agreed {
        Agreed {
            change: cluster::Change::default(),
            at: Position(at),
            trace: traced(99),
        }
    }

    fn of(machine: &str) -> Subject {
        Subject::Machine(MachineId::from(machine))
    }

    #[tokio::test]
    async fn work_links_to_the_change_that_triggered_it_once() {
    crate::probe_log();
        let agreed = virtax_cluster::agreed::Sender::new();
        let heard = agreed.subscribe();
        let triggers = Triggers::new(heard);
        agreed.send(started("m1", 3, traced(1)));
        agreed.send(other(4));
        assert_eq!(
            triggers.take(&of("m1"), 4).await,
            Some(Triggered {
                at: 3,
                trace: traced(1)
            })
        );
        assert_eq!(triggers.take(&of("m1"), 4).await, None);
        agreed.send(other(5));
        assert_eq!(
            triggers.take(&of("m1"), 5).await,
            None,
            "work started later by something else links to no earlier change"
        );
    }

    #[tokio::test]
    async fn a_change_newer_than_the_state_acted_on_waits_for_its_work() {
    crate::probe_log();
        let agreed = virtax_cluster::agreed::Sender::new();
        let heard = agreed.subscribe();
        let triggers = Triggers::new(heard);
        agreed.send(started("m1", 7, traced(2)));
        assert_eq!(triggers.take(&of("m1"), 6).await, None);
        triggers.keep(6, &|_| false).await;
        assert_eq!(triggers.take(&of("m1"), 7).await.map(|t| t.at), Some(7));
    }

    #[tokio::test]
    async fn a_change_heard_just_after_its_state_still_triggers() {
    crate::probe_log();
        let agreed = virtax_cluster::agreed::Sender::new();
        let heard = agreed.subscribe();
        let triggers = std::sync::Arc::new(Triggers::new(heard));
        let taking = {
            let triggers = std::sync::Arc::clone(&triggers);
            tokio::spawn(async move { triggers.take(&of("m1"), 8).await })
        };
        tokio::time::sleep(Duration::from_millis(5)).await;
        agreed.send(started("m1", 8, traced(3)));
        assert_eq!(taking.await.unwrap().map(|t| t.at), Some(8));
    }

    #[tokio::test]
    async fn only_what_concerns_this_worker_is_kept() {
    crate::probe_log();
        let agreed = virtax_cluster::agreed::Sender::new();
        let heard = agreed.subscribe();
        let triggers = Triggers::new(heard);
        for n in 0..20 {
            agreed.send(started(&format!("m{n}"), n + 1, traced(1)));
        }
        triggers.keep(20, &|subject| *subject == of("m3")).await;
        assert_eq!(triggers.held().await, 1);
    }

    #[tokio::test]
    async fn an_untraced_change_replaces_an_earlier_traced_one() {
    crate::probe_log();
        let agreed = virtax_cluster::agreed::Sender::new();
        let heard = agreed.subscribe();
        let triggers = Triggers::new(heard);
        agreed.send(started("m1", 1, traced(1)));
        agreed.send(started("m1", 2, None));
        assert_eq!(
            triggers.take(&of("m1"), 2).await,
            Some(Triggered { at: 2, trace: None })
        );
    }
}
