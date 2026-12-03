//! A moving machine's packets go to the worker it moves to from the moment
//! it is held still: that worker takes them first and keeps them on the
//! taps it holds for the machine, then this worker sends the machine's
//! packets there. Nothing sent to the machine during the switch is left on
//! this worker's tap, where it would be lost when this worker's vmm ends.

use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};

use super::{Cluster, LEFT_BEHIND, Processes, Shared, lock};
use crate::names::*;
use crate::state::Machine;

/// How long the worker a machine moves to may take to take its packets.
const REDIRECTING: Duration = Duration::from_secs(2);

/// How many frames each queue of a coming machine's tap holds unread before
/// it drops what arrives: about 100 ms of 1,500-byte frames at line rate,
/// and 15 MB of frames a queue at most.
pub(super) const COMING_QUEUE: u32 = 10_000;

/// Where this worker sends the packets of one of a machine's nets.
pub(super) enum Toward {
    /// Into the tap of this name, here.
    Tap(String),
    /// To the worker the machine moves to.
    Worker(NodeName),
}

impl<C: Cluster, P: Processes> Shared<C, P> {
    /// Sends the packets of `id`, held still here, to `to` from now on: `to`
    /// first carries its connections and takes its packets onto the taps it
    /// holds for it, then this worker sends them there. A `to` of a build
    /// without this call takes them at the hand-over, as before.
    pub(super) async fn redirect(
        &self,
        id: &MachineId,
        wanted: &Machine,
        to: &NodeName,
        by: Instant,
    ) -> anyhow::Result<()> {
        let started = Instant::now();
        let within = REDIRECTING.min(by.saturating_duration_since(started));
        if within.is_zero() {
            bail!("the machine may not be held still long enough for {to} to take its packets");
        }
        let nets = self.nets_of(id, wanted);
        let Some(mut peer) = self.parts.cluster.peer(to) else {
            return Ok(());
        };
        let connections = self.connections_on(&nets)?;
        let flows = connections.as_ref().map_or(0, |connections| {
            connections.public.len() + connections.outside.len()
        });
        let asked = tokio::time::timeout(
            within,
            peer.redirect(crate::proto::RedirectRequest {
                machine: id.0.clone(),
                from: self.node().0,
                connections,
                left_behind_ms: u64::try_from(LEFT_BEHIND.as_millis()).unwrap_or(u64::MAX),
            }),
        )
        .await
        .map_err(|_| {
            anyhow!(
                "{to} did not take the machine's packets within the {} ms the machine may still be held still",
                within.as_millis()
            )
        })?;
        let taken_us = match asked {
            Ok(answer) => answer.into_inner().redirected_us,
            Err(status) if status.code() == tonic::Code::Unimplemented => {
                tracing::info!(%id, %to, "the worker it moves to takes its packets at the hand-over, as its build does");
                return Ok(());
            }
            Err(status) => bail!(
                "{to} did not take the machine's packets: {}",
                status.message()
            ),
        };
        let told = started.elapsed();
        for (_, address) in &nets {
            self.point(id, *address, &Toward::Worker(to.clone()))
                .with_context(|| format!("its packets are not sent on to {to}"))?;
        }
        lock(&self.redirected).insert(id.clone());
        tracing::info!(
            %id,
            %to,
            redirect_us = started.elapsed().as_micros(),
            told_us = told.as_micros(),
            taken_us,
            flows,
            nets = nets.len(),
            "the machine's packets go to the worker it moves to from now on, as it is held still"
        );
        Ok(())
    }

    /// Takes the packets of a machine on its way here, held still where it
    /// runs: its connections are carried here and its nets' packets go into
    /// the taps held for it, where they wait until it runs. Says how long it
    /// took.
    pub(super) fn redirected_here(
        &self,
        request: &crate::proto::RedirectRequest,
    ) -> anyhow::Result<u64> {
        let started = Instant::now();
        let id = MachineId::from(request.machine.as_str());
        let nets = lock(&self.expecting)
            .get(&id)
            .map(|expected| expected.nets.clone())
            .ok_or_else(|| anyhow!("no machine {id} is on its way here"))?;
        if let (Some(network), Some(connections)) = (&self.parts.network, &request.connections) {
            let addresses: Vec<std::net::Ipv4Addr> =
                nets.iter().map(|(_, address)| *address).collect();
            let carried = network
                .lock()
                .expect("the network is not poisoned")
                .carry_for(
                    &addresses,
                    &crate::peers::connections_of(connections),
                    Duration::from_millis(request.left_behind_ms),
                )
                .context("its connections are not carried here")?;
            self.carried(&id, carried);
        }
        for (tap, address) in &nets {
            self.point(&id, *address, &Toward::Tap(tap.clone()))
                .context("its packets do not come here")?;
        }
        let took = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        tracing::info!(%id, from = %request.from, nets = nets.len(), took_us = took, "a coming machine is held still where it runs: its packets come here and wait on its taps");
        Ok(took)
    }

    /// Keeps, with machine `id` on its way here, what carrying its
    /// connections added, to undo it if the machine does not come.
    pub(super) fn carried(&self, id: &MachineId, carried: virtax_network::Carried) {
        if let Some(expected) = lock(&self.expecting).get_mut(id) {
            expected.carried = Some(match expected.carried.take() {
                Some(earlier) => earlier.with(carried),
                None => carried,
            });
        }
    }

    /// Sends this worker's packets for `address`, a net of `id`, `toward`.
    pub(super) fn point(
        &self,
        id: &MachineId,
        address: std::net::Ipv4Addr,
        toward: &Toward,
    ) -> anyhow::Result<()> {
        #[cfg(test)]
        flips::told(&self.node(), id, address, toward);
        let Some(network) = &self.parts.network else {
            return Ok(());
        };
        let place = match toward {
            Toward::Tap(tap) => virtax_network::Place::Here { tap: tap.parse()? },
            Toward::Worker(to) => virtax_network::Place::On {
                worker: self
                    .parts
                    .cluster
                    .worker_at(to)
                    .ok_or_else(|| anyhow!("{to} is not a worker this worker knows of"))?,
            },
        };
        let at = virtax_network::Position(self.parts.cluster.position());
        network
            .lock()
            .expect("the network is not poisoned")
            .moved(address, &place, at)?;
        tracing::debug!(%id, %address, "the net is pointed elsewhere");
        Ok(())
    }

    /// The connections of the nets `nets` this worker's network keeps, for
    /// the worker a machine moves to; none without a network.
    pub(super) fn connections_on(
        &self,
        nets: &[(String, std::net::Ipv4Addr)],
    ) -> anyhow::Result<Option<crate::proto::Connections>> {
        let Some(network) = &self.parts.network else {
            return Ok(None);
        };
        let mut network = network.lock().expect("the network is not poisoned");
        let mut all = virtax_network::Connections::default();
        for (_, address) in nets {
            let found = network
                .connections(*address)
                .context("its connections are not read from this worker's network")?;
            all.public.extend(found.public);
            all.outside.extend(found.outside);
        }
        Ok(Some(crate::peers::connections_to_wire(&all)))
    }
}

/// What the tests see of where each worker sends a machine's packets: the
/// stand-in workers have no network.
#[cfg(test)]
pub(super) mod flips {
    use std::sync::Mutex;

    use super::Toward;
    use crate::names::{MachineId, NodeName};

    static TOLD: Mutex<Vec<String>> = Mutex::new(Vec::new());

    pub fn told(node: &NodeName, id: &MachineId, address: std::net::Ipv4Addr, toward: &Toward) {
        let toward = match toward {
            Toward::Tap(_) => String::from("here"),
            Toward::Worker(to) => format!("to {to}"),
        };
        said(format!("{node}: {id} {address} {toward}"));
    }

    pub fn said(line: String) {
        TOLD.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(line);
    }

    /// What was told about machine `id`, in order.
    pub fn of(id: &str) -> Vec<String> {
        TOLD.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|line| line.split(' ').nth(1) == Some(id))
            .cloned()
            .collect()
    }
}
