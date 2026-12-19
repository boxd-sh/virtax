//! How a moving machine is built where it runs now, as its vmm says, for the
//! worker it moves to: what that worker prepares a vmm as ahead of the switch.

use super::{ASKING, Cluster, Hand, MachineId, Processes, seen_now, vmm};

impl<C: Cluster, P: Processes> Hand<C, P> {
    /// How this worker's vmm has the machine built, or none when it does not
    /// say: the worker it moves to then takes and starts it at the carry-on.
    pub(super) async fn as_built(&mut self) -> Option<virtax_vmm::AsBuilt> {
        self.asked_built(false).await.0
    }

    /// As [`Self::as_built`], with the MSRs the machine's state carries, for
    /// the worker it moves to: asked when a move is prepared, never on a
    /// start's or a wake's path, and never while the machine is held still.
    pub(super) async fn as_built_for_a_move(&mut self) -> Option<virtax_vmm::AsBuilt> {
        self.asked_built(true).await.0
    }

    /// Shows the worker the machine moves to the assets it sees, for as long
    /// as the move holds what this gives: nothing for a machine without
    /// assets, or whose vmm does not say which file they are.
    pub(super) async fn shows(
        &mut self,
        id: &MachineId,
        built: Option<&virtax_vmm::AsBuilt>,
    ) -> Option<crate::peers::Shows> {
        built?.assets.as_ref()?;
        let seen = match seen_now(self.running.as_ref()).await {
            Ok(seen) => seen?,
            Err(error) => {
                tracing::warn!(%id, "the assets the machine sees are not shown to the worker it moves to: {error:#}");
                return None;
            }
        };
        let name: virtax_vmm::assets::SeenName = match seen.assets.parse() {
            Ok(name) => name,
            Err(error) => {
                tracing::warn!(%id, "the assets the machine sees are not shown to the worker it moves to: {error}");
                return None;
            }
        };
        let kept = virtax_vmm::assets::seen::kept(&self.shared.parts.processes.assets(), &name);
        if seen.file != kept {
            tracing::info!(%id, assets = %name, file = %seen.file.display(), "the assets the machine sees are not shown to the worker it moves to: its vmm has them from a file other than the one this worker keeps them in");
            return None;
        }
        Some(self.shared.showing.show(name.as_str(), kept))
    }

    /// As [`Self::as_built`], with the blocks the vmm says it cannot have
    /// back from the storage server, from the same answer.
    pub(super) async fn as_built_and_lost(&mut self) -> (Option<virtax_vmm::AsBuilt>, Vec<String>) {
        self.asked_built(false).await
    }

    async fn asked_built(&mut self, msrs: bool) -> (Option<virtax_vmm::AsBuilt>, Vec<String>) {
        let Some(running) = self.running.as_mut() else {
            return (None, Vec::new());
        };
        let asked =
            tokio::time::timeout(ASKING, running.orders.holding(vmm::HoldingRequest { msrs }));
        let (built, lost) = match asked.await {
            Ok(Ok(answer)) => match answer.into_inner().holding {
                Some(vmm::holding_answer::Holding::Busy(busy)) => {
                    (busy.built.map(|built| *built), busy.lost)
                }
                Some(vmm::holding_answer::Holding::Spare(_)) | None => (None, Vec::new()),
            },
            Ok(Err(status)) => {
                tracing::warn!(status = %status.message(), "the vmm does not say how its machine is built; the worker it moves to takes and starts it");
                (None, Vec::new())
            }
            Err(_) => {
                tracing::warn!(
                    "the vmm does not answer how its machine is built; the worker it moves to takes and starts it"
                );
                (None, Vec::new())
            }
        };
        if let Some(built) = &built {
            tracing::info!(
                memory = built.memory,
                room_cpus = built.room_cpus,
                room_memory = built.room_memory,
                queues = built.queues,
                present = ?built.present,
                blocks = built.blocks.len(),
                "the machine is built so here; the worker it moves to builds its vmm ahead the same"
            );
        }
        (built, lost)
    }
}

/// Whether the vmm has the machine built as `then` said, but for the MSRs,
/// which only an answer for a move says, and which one vmm never changes.
pub(super) fn built_the_same(now: &Option<vmm::AsBuilt>, then: &Option<vmm::AsBuilt>) -> bool {
    let without = |built: &Option<vmm::AsBuilt>| {
        built.clone().map(|built| vmm::AsBuilt {
            msrs: Vec::new(),
            ..built
        })
    };
    without(now) == without(then)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn built(msrs: Vec<u32>) -> Option<vmm::AsBuilt> {
        Some(vmm::AsBuilt {
            memory: 64 << 20,
            shown: "leaf 0x7.0 Ebx 0x1".into(),
            msrs,
            ..Default::default()
        })
    }

    /// The hold's compares are as they were: a build said with its MSRs, for
    /// the move, is the same as the one said without them during the hold.
    #[test]
    fn two_builds_that_differ_only_in_their_msrs_are_the_same() {
        assert!(built_the_same(
            &built(Vec::new()),
            &built(vec![0x10, 0x1db])
        ));
        assert!(built_the_same(&built(vec![0x10]), &built(vec![0x1db])));
        let other = built(Vec::new()).map(|built| vmm::AsBuilt {
            memory: 128 << 20,
            ..built
        });
        assert!(!built_the_same(&other, &built(Vec::new())));
        assert!(!built_the_same(&None, &built(Vec::new())));
    }
}
