use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;
use virtax_machine::{MachineId, Phase};

use super::machine::{self, Unreachable};
use crate::state::{Host, HostId, HostTarget, Learned};

/// How long the connections for a host whose machine is being woken are
/// held before they are answered as for a machine that does not answer.
pub const WAKING: Duration = Duration::from_secs(10);

pub type Asked = Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;

/// How this node asks the cluster to wake a hibernated machine for a host.
pub trait Asker: Send + Sync + 'static {
    fn wake(&self, machine: &MachineId, host: &HostId) -> Asked;
}

/// The machines this node has asked the cluster to wake, and since when:
/// one ask for every connection that arrives while it wakes. An ask is over
/// once the machine runs, or after [`WAKING`]: a machine that sleeps again
/// is asked again for whoever comes then.
#[derive(Clone)]
pub struct Wakes {
    asker: Arc<dyn Asker>,
    asked: Arc<Mutex<HashMap<MachineId, Instant>>>,
}

impl Wakes {
    pub fn new(asker: Arc<dyn Asker>) -> Self {
        Self {
            asker,
            asked: Arc::default(),
        }
    }

    /// Where the host's machine is reached. For a host that wakes, a
    /// hibernated machine is woken and the caller held until it runs, for
    /// at most [`WAKING`]; anything else is answered as this node's view has
    /// it now.
    pub async fn reach(&self, learned: &Learned, host: &Host) -> Result<SocketAddr, Unreachable> {
        let first = machine::reach(&learned.borrow(), host.to.as_ref());
        let to = match (&first, &host.to) {
            (
                Err(Unreachable::NotRunning {
                    phase: Phase::Hibernated,
                    ..
                }),
                Some(to),
            ) if host.wakes => to,
            _ => return first,
        };
        self.ask(learned, to, &host.id);
        let mut learned = learned.clone();
        let started = Instant::now();
        let woken = tokio::time::timeout(WAKING, async {
            loop {
                let reached = machine::reach(&learned.borrow_and_update(), Some(to));
                if let Ok(at) = reached {
                    return Some(at);
                }
                if learned.changed().await.is_err() {
                    return None;
                }
            }
        })
        .await;
        match woken {
            Ok(Some(at)) => {
                tracing::info!(machine = %to.machine, host = %host.id, waited_ms = started.elapsed().as_millis(), "a woken machine runs: its held connection goes on");
                Ok(at)
            }
            Ok(None) | Err(_) => {
                tracing::info!(machine = %to.machine, host = %host.id, "the machine did not run within the time a woken machine is waited for");
                first
            }
        }
    }

    fn ask(&self, learned: &Learned, to: &HostTarget, host: &HostId) {
        let machine = &to.machine;
        let since = Instant::now();
        {
            let mut asked = self.asked.lock().expect("the asked wakes are not poisoned");
            asked.retain(|_, since| since.elapsed() < WAKING);
            if asked.contains_key(machine) {
                return;
            }
            asked.insert(machine.clone(), since);
        }
        tracing::info!(%machine, %host, "a connection for a hibernated machine's host wakes it");
        let asking = self.asker.wake(machine, host);
        let (asked, mut learned, to) = (Arc::clone(&self.asked), learned.clone(), to.clone());
        // The ask is over once the machine runs, whether or not a connection
        // still waits for it; or after WAKING, as before.
        tokio::spawn(async move {
            let machine = &to.machine;
            if let Err(why) = asking.await {
                tracing::warn!(%machine, %why, "the cluster did not take the wake");
            }
            let runs = learned.wait_for(|view| machine::reach(view, Some(&to)).is_ok());
            let _ = tokio::time::timeout_at(since + WAKING, runs).await;
            let mut asked = asked.lock().expect("the asked wakes are not poisoned");
            if asked.get(machine) == Some(&since) {
                asked.remove(machine);
            }
        });
    }
}

#[cfg(test)]
mod tests;
