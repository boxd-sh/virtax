use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use tokio::sync::watch;

use std::collections::BTreeMap;

use crate::link::Order;
use crate::names::{NodeName, PointId, VolumeName};
use crate::record::{Change, Record, Saved};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Served {
    Warm,
    Dropped,
}

#[derive(Default)]
pub struct Here {
    pub served: BTreeMap<VolumeName, Served>,
    pub states: BTreeMap<PointId, Saved>,
}

pub struct Cluster {
    pub node: NodeName,
    path: PathBuf,
    record: Mutex<Record>,
    here: Mutex<Here>,
    changed: watch::Sender<u64>,
    failures: Mutex<Vec<(Order, String)>>,
}

#[derive(Debug, thiserror::Error)]
pub enum Unmet {
    #[error("waited {0:?} for {1}")]
    TimedOut(Duration, String),
    #[error("the storage server says {order:?} failed: {why}")]
    Failed { order: Order, why: String },
}

impl Cluster {
    pub fn new(node: NodeName, path: PathBuf, record: Record) -> anyhow::Result<Self> {
        record.store(&path)?;
        Ok(Self {
            node,
            path,
            record: Mutex::new(record),
            here: Mutex::new(Here::default()),
            changed: watch::Sender::new(0),
            failures: Mutex::new(Vec::new()),
        })
    }

    pub fn read<T>(&self, look: impl FnOnce(&Record) -> T) -> T {
        look(&self.record.lock().expect("the record is not poisoned"))
    }

    pub fn here<T>(&self, change: impl FnOnce(&mut Here) -> T) -> T {
        let answer = change(&mut self.here.lock().expect("what is here is not poisoned"));
        self.changed.send_modify(|generation| *generation += 1);
        answer
    }

    pub fn change<T>(&self, change: impl FnOnce(&mut Record) -> T) -> anyhow::Result<T> {
        let mut record = self.record.lock().expect("the record is not poisoned");
        let mut changed = record.clone();
        let answer = change(&mut changed);
        if changed != *record {
            changed.store(&self.path)?;
            *record = changed;
            drop(record);
            self.changed.send_modify(|generation| *generation += 1);
        }
        Ok(answer)
    }

    pub fn told(&self, change: &Change) {
        let node = self.node.clone();
        match self.change(|record| record.told(change, &node)) {
            Ok(Ok(())) => tracing::info!(?change, "told"),
            Ok(Err(refused)) => {
                tracing::warn!(?change, %refused, "told of something the record lacks")
            }
            Err(error) => tracing::error!(?change, "cannot store the record: {error:#}"),
        }
    }

    pub fn failed(&self, order: Order, why: String) {
        tracing::error!(?order, %why, "the storage server says an order failed");
        self.failures
            .lock()
            .expect("the failures are not poisoned")
            .push((order, why));
        self.changed.send_modify(|generation| *generation += 1);
    }

    fn failure(&self, of: &dyn Fn(&Order) -> bool) -> Option<Unmet> {
        let failures = self.failures.lock().expect("the failures are not poisoned");
        failures
            .iter()
            .find(|(order, _)| of(order))
            .map(|(order, why)| Unmet::Failed {
                order: order.clone(),
                why: why.clone(),
            })
    }

    pub async fn until<T>(
        &self,
        patience: Duration,
        what: &str,
        of: impl Fn(&Order) -> bool,
        mut done: impl FnMut(&Record) -> Option<T>,
    ) -> Result<T, Unmet> {
        self.wait(patience, what, of, || self.read(&mut done)).await
    }

    pub async fn until_here<T>(
        &self,
        patience: Duration,
        what: &str,
        of: impl Fn(&Order) -> bool,
        mut done: impl FnMut(&Here) -> Option<T>,
    ) -> Result<T, Unmet> {
        self.wait(patience, what, of, || {
            done(&self.here.lock().expect("what is here is not poisoned"))
        })
        .await
    }

    async fn wait<T>(
        &self,
        patience: Duration,
        what: &str,
        of: impl Fn(&Order) -> bool,
        mut done: impl FnMut() -> Option<T>,
    ) -> Result<T, Unmet> {
        let mut changes = self.changed.subscribe();
        let waiting = async {
            loop {
                changes.mark_unchanged();
                if let Some(answer) = done() {
                    return Ok(answer);
                }
                if let Some(failed) = self.failure(&of) {
                    return Err(failed);
                }
                if changes.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        };
        tokio::time::timeout(patience, waiting)
            .await
            .map_err(|_| Unmet::TimedOut(patience, what.to_owned()))?
    }
}
