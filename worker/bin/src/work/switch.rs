//! The switch of a moving machine as the one change the move is: held still,
//! its state and the last of its memory sent straight to the worker it moves
//! to, its disks let go as they are, and the cluster asked once that the
//! machine is on that worker. Nothing is frozen, saved to the pool or taken as
//! a point while the machine is held still.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use virtax_vmm as vmm;

use super::{
    Cluster, Hand, Leaving, MOVING_ON, Phase, Processes, STILL_AFTER, TELLING_RUN, disks, lock,
    memory_name, refused, straight,
};
use crate::link::Order;
use crate::names::*;
use crate::state::{Machine, Released, Switch};

/// How a switch ended.
pub(super) enum Switched {
    /// The cluster agreed that the machine is on the other worker.
    Agreed(Took),
    /// The machine is still this worker's: called off before the change was
    /// proposed, or the change refused.
    CalledOff(anyhow::Error),
}

/// How long each step of an agreed switch took, from the moment the machine
/// was held still.
pub(super) struct Took {
    pub(super) saved: Duration,
    pub(super) last: Duration,
    pub(super) released: Duration,
    pub(super) handed: Duration,
    pub(super) agreed: Duration,
    pub(super) held: Duration,
}

/// How the disks' part of a switch ended before the change.
enum Handing {
    /// Let go as they are and read by the other worker up to there.
    Handed,
    /// Not let go: the switch is called off.
    NotReleased(anyhow::Error),
}

/// What the switch has ready before it proposes the change.
struct Ready {
    released: Vec<Released>,
    saved: Duration,
    last: Duration,
    released_at: Duration,
    handed: Duration,
}

impl<C: Cluster, P: Processes> Hand<C, P> {
    /// Whether a move away from this worker may switch without a point: the
    /// other worker has a vmm built ahead for the machine, and this worker's
    /// storage server lets disks go as they are.
    pub(super) fn switches_straight(&self, prepared: bool) -> bool {
        prepared
            && self.move_way == virtax_cluster::configuration::MoveWay::Straight
            && !self.cannot_release.load(Ordering::Relaxed)
    }

    /// The end of a move whose rounds are done and whose other worker has a
    /// vmm built ahead: the switch, then the machine runs there, or on here
    /// when the switch is called off.
    pub(super) async fn move_straight(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        to: &NodeName,
        left: Vec<straight::Run>,
        built: Option<vmm::AsBuilt>,
        disks: Option<disks::DisksTold>,
    ) -> anyhow::Result<()> {
        let still = Instant::now();
        self.progress(id, to, crate::progress::Step::SwitchingOver);
        tracing::info!(%id, %to, "moving the machine: it is held still for the switch, with no point");
        match self
            .switch_over(id, wanted, to, still, left, built, disks)
            .await
        {
            Switched::Agreed(took) => {
                self.progress(
                    id,
                    to,
                    crate::progress::Step::Done {
                        held_still_ms: u64::try_from(took.held.as_millis()).unwrap_or(u64::MAX),
                    },
                );
                tracing::info!(
                    %id,
                    %to,
                    held_ms = took.held.as_millis(),
                    saved_ms = took.saved.as_millis(),
                    last_ms = took.last.as_millis(),
                    released_ms = took.released.as_millis(),
                    handed_ms = took.handed.as_millis(),
                    agreed_ms = took.agreed.as_millis(),
                    "the machine moved and runs there"
                );
            }
            Switched::CalledOff(why) => {
                let why = format!("{why:#}");
                tracing::warn!(%id, %to, held_ms = still.elapsed().as_millis(), "the move is called off: {why}");
                let volumes: Vec<VolumeName> = wanted
                    .disks
                    .iter()
                    .map(|disk| disk.volume.clone())
                    .collect();
                let unknown = self.parts.link.heard.read(|heard| heard.release_unknown);
                if !volumes.is_empty()
                    && !unknown
                    && let Err(error) = self.resume_disks(&volumes).await
                {
                    tracing::error!(%id, %to, "the disks let go for the switch are not taken back: {error:#}");
                }
                self.stay(id, wanted, to, &why, None).await;
            }
        }
        Ok(())
    }

    /// The switch of `id` to `to`, after rounds that left `left` to send:
    /// `built` is how its vmm had it built when `to` was asked to expect it.
    #[expect(clippy::too_many_arguments, reason = "the steps of one switch")]
    pub(super) async fn switch_over(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        to: &NodeName,
        still: Instant,
        left: Vec<straight::Run>,
        built: Option<vmm::AsBuilt>,
        disks: Option<disks::DisksTold>,
    ) -> Switched {
        let at_most = wanted.held_still_at_most.unwrap_or(STILL_AFTER);
        let ready = match self
            .ready_to_switch(id, wanted, to, still, at_most, left, built, disks)
            .await
        {
            Ok(ready) => ready,
            Err(error) => return Switched::CalledOff(error),
        };
        let switch = Switch {
            machine: id.clone(),
            from: self.node(),
            to: to.clone(),
            volumes: ready.released,
        };
        let proposed = self.parts.cluster.switch(switch, still + at_most).await;
        let at = match proposed {
            Ok(at) => at,
            Err(crate::cluster::Unswitched::NotProposed(why)) => {
                return Switched::CalledOff(anyhow!(
                    "the switch was not proposed within the {} s a moving machine may be held still: {why}",
                    at_most.as_secs_f64()
                ));
            }
            Err(crate::cluster::Unswitched::Refused(why)) => {
                let on = self
                    .parts
                    .cluster
                    .state()
                    .machines
                    .get(id)
                    .and_then(|machine| machine.on.clone());
                if on.as_ref() != Some(to) {
                    return Switched::CalledOff(anyhow!("the cluster refused the switch: {why}"));
                }
                tracing::info!(%id, %to, "the switch was refused when proposed again, and the cluster has the machine on the other worker: it was agreed");
                self.parts.cluster.position()
            }
        };
        let agreed = still.elapsed();
        tracing::info!(%id, %to, at, agreed_us = agreed.as_micros(), "the move's switch is agreed: the machine is the other worker's");
        let ran_us = self.tell_run(id, to, at).await;
        let held = still.elapsed();
        tracing::info!(
            %id,
            %to,
            paused_saved_us = ready.saved.as_micros(),
            last_us = ready.last.saturating_sub(ready.saved).as_micros(),
            released_us = ready.released_at.saturating_sub(ready.saved).as_micros(),
            handed_us = ready.handed.saturating_sub(ready.last.max(ready.released_at)).as_micros(),
            agreed_us = agreed.saturating_sub(ready.handed).as_micros(),
            run_us = held.saturating_sub(agreed).as_micros(),
            ran_us = ?ran_us,
            held_us = held.as_micros(),
            "the move's switch, step by step"
        );
        let volumes: Vec<VolumeName> = wanted
            .disks
            .iter()
            .map(|disk| disk.volume.clone())
            .collect();
        if let Some(entry) = lock(&self.held).0.get_mut(id) {
            entry.volumes.clear();
        }
        self.keep_held();
        if let Err(error) = self.give_up_disks(&volumes).await {
            tracing::warn!(%id, %to, "the disks the machine took with it are not given up here yet: {error:#}");
        }
        if let Err(error) = self.give_up_machine(id, Leaving::Leaves).await {
            tracing::warn!(%id, %to, "what this worker had of the machine that moved is not given up yet: {error:#}");
        }
        Switched::Agreed(Took {
            saved: ready.saved,
            last: ready.last,
            released: ready.released_at,
            handed: ready.handed,
            agreed,
            held,
        })
    }

    /// Everything of the switch up to the change: the machine held still,
    /// its state taken and sent with the last of its memory, its disks let
    /// go as they are, its connections and packets handed to `to`.
    #[expect(clippy::too_many_arguments, reason = "the steps of one switch")]
    async fn ready_to_switch(
        &mut self,
        id: &MachineId,
        wanted: &Machine,
        to: &NodeName,
        still: Instant,
        at_most: Duration,
        left: Vec<straight::Run>,
        built: Option<vmm::AsBuilt>,
        disks: Option<disks::DisksTold>,
    ) -> anyhow::Result<Ready> {
        let remaining = || at_most.saturating_sub(still.elapsed());
        let peer = self
            .parts
            .cluster
            .peer(to)
            .ok_or_else(|| anyhow!("{to} cannot be reached for the switch"))?;
        let held = lock(&self.held)
            .0
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("it has no memory on this worker"))?;
        let volumes: Vec<VolumeName> = wanted
            .disks
            .iter()
            .map(|disk| disk.volume.clone())
            .collect();
        let running = self
            .running
            .as_mut()
            .ok_or_else(|| anyhow!("it has no vmm on this worker"))?;
        if running.phase == Phase::Running {
            running
                .orders
                .pause(vmm::PauseRequest {})
                .await
                .map_err(refused("pause"))?;
        }
        self.shared
            .redirect(id, wanted, to, still + at_most)
            .await?;
        let state = running
            .orders
            .save(vmm::SaveRequest {})
            .await
            .map_err(refused("save"))?
            .into_inner();
        let saved = still.elapsed();
        let (now_built, lost) = self.as_built_and_lost().await;
        if !lost.is_empty() {
            bail!(
                "its vmm cannot stop the queues of {} or have them back from the storage server; it runs on here, and the move can be tried again",
                lost.join(", ")
            );
        }
        if now_built != built {
            bail!(
                "its vmm here has it built otherwise than when {to} was asked to expect it; it runs on here, and the move can be tried again"
            );
        }
        drop(disks);
        for volume in &volumes {
            self.parts.link.order(Order::Release(volume.clone()));
        }
        let memory = self.parts.memory.clone();
        let carried: u64 = left.iter().map(|run| run.len).sum();
        let mut runs = left;
        let mut written = 0;
        for region in &held.regions {
            for (from, len) in memory
                .written(&region.name, region.size)
                .context("the host module does not say what the machine wrote last")?
            {
                written += len;
                runs.push(straight::Run {
                    at: region.at + from,
                    len,
                });
            }
        }
        let reader = memory
            .reader(&memory_name(id))
            .context("the machine's memory cannot be read to be sent")?;
        tracing::info!(%id, %to, carried_bytes = carried, written_bytes = written, "the last carries what the rounds left and what was written since");
        let sending = async {
            let sent = tokio::time::timeout(
                remaining(),
                straight::send_last(&peer, reader, straight::units(&runs), &id.0, state.bytes),
            )
            .await;
            (sent, still.elapsed())
        };
        let releasing = async {
            let released = self
                .until_heard(
                    remaining(),
                    "its disks to be let go as they are",
                    |order| matches!(order, Order::Release(volume) if volumes.contains(volume)),
                    |heard| {
                        volumes
                            .iter()
                            .all(|volume| heard.released.contains_key(volume))
                    },
                )
                .await;
            let released_at = still.elapsed();
            let handed = match released {
                Ok(()) => {
                    let released: Vec<Released> = self.parts.link.heard.read(|heard| {
                        volumes
                            .iter()
                            .filter_map(|volume| heard.released.get(volume).cloned())
                            .collect()
                    });
                    tokio::time::timeout(remaining(), self.hand_disks(id, to, &released))
                        .await
                        .map_err(|_| {
                            anyhow!(
                                "{to} did not read the disks up to where they were let go within the {} s it may be held still",
                                at_most.as_secs_f64()
                            )
                        })
                        .and_then(|handed| handed)
                        .map(|()| Handing::Handed)
                }
                Err(error) => Ok(Handing::NotReleased(error)),
            };
            (handed, released_at, still.elapsed())
        };
        let ((sent, last), (handed, released_at, disks_handed)) = tokio::join!(sending, releasing);
        if let Handing::NotReleased(error) = handed? {
            let unknown = self.parts.link.heard.read(|heard| {
                heard.release_unknown
                    && volumes
                        .iter()
                        .all(|volume| !heard.released.contains_key(volume))
            });
            if unknown && !volumes.is_empty() {
                self.cannot_release.store(true, Ordering::Relaxed);
                tracing::warn!(%id, %to, "this worker's storage server let none of the machine's disks go as they are: moves away from this worker switch through a point from now on");
            }
            return Err(error.context("its disks were not let go as they are in time"));
        }
        let (sent, ready_us) = sent.map_err(|_| {
            anyhow!(
                "{to} did not take the last of the machine within the {} s it may be held still",
                at_most.as_secs_f64()
            )
        })??;
        tracing::info!(%id, %to, last_bytes = sent.data, last_zero_bytes = sent.zeros, ready_us, "the last of the machine is on the other worker");
        tracing::info!(%id, %to, disks_handed_us = disks_handed.saturating_sub(released_at).as_micros(), "its disks were read there up to where they were let go");
        let released: Vec<Released> = self.parts.link.heard.read(|heard| {
            volumes
                .iter()
                .filter_map(|volume| heard.released.get(volume).cloned())
                .collect()
        });
        if released.len() != volumes.len() {
            bail!("not every disk of the machine was let go as it is");
        }
        tokio::time::timeout(
            remaining(),
            self.send_ahead(id, wanted, to, &[], &[], &PointId::from("")),
        )
        .await
        .map_err(|_| {
            anyhow!(
                "{to} did not take the machine's connections within the {} s it may be held still",
                at_most.as_secs_f64()
            )
        })??;
        let handed = still.elapsed();
        if handed >= at_most {
            bail!(
                "it would be held still longer than the {} s a moving machine may be: its state and last took {:.3} s, its disks {:.3} s",
                at_most.as_secs_f64(),
                last.as_secs_f64(),
                released_at.as_secs_f64()
            );
        }
        Ok(Ready {
            released,
            saved,
            last,
            released_at,
            handed,
        })
    }

    /// Tells `to` that the switch is agreed at `at`, again until it answers
    /// that the machine runs or [`MOVING_ON`] has passed: in microseconds it
    /// took there, when it answered.
    async fn tell_run(&self, id: &MachineId, to: &NodeName, at: u64) -> Option<u64> {
        let since = Instant::now();
        loop {
            let Some(mut peer) = self.parts.cluster.peer(to) else {
                tracing::warn!(%id, %to, "the worker the machine moved to cannot be told to run it");
                return None;
            };
            let told = tokio::time::timeout(
                TELLING_RUN,
                peer.run(crate::proto::RunRequest {
                    machine: id.0.clone(),
                    at,
                }),
            )
            .await;
            match told {
                Ok(Ok(answer)) => return Some(answer.into_inner().ran_us),
                Ok(Err(status)) if since.elapsed() < MOVING_ON => {
                    tracing::warn!(%id, %to, "the worker the machine moved to does not run it yet; it is told again: {}", status.message());
                }
                Err(_) if since.elapsed() < MOVING_ON => {
                    tracing::warn!(%id, %to, "the worker the machine moved to did not answer within {} s; it is told again", TELLING_RUN.as_secs());
                }
                Ok(Err(status)) => {
                    tracing::error!(%id, %to, "the worker the machine moved to did not run it within {} s: {}", MOVING_ON.as_secs(), status.message());
                    return None;
                }
                Err(_) => {
                    tracing::error!(%id, %to, "the worker the machine moved to did not answer within {} s", MOVING_ON.as_secs());
                    return None;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}
