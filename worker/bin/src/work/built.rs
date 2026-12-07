//! How a moving machine is built where it runs now, as its vmm says, for the
//! worker it moves to: what that worker prepares a vmm as ahead of the switch.

use super::{ASKING, Cluster, Hand, MachineId, Processes, seen_now, vmm};

impl<C: Cluster, P: Processes> Hand<C, P> {
    /// How this worker's vmm has the machine built, or none when it does not
    /// say: the worker it moves to then takes and starts it at the carry-on.
    pub(super) async fn as_built(&mut self) -> Option<virtax_vmm::AsBuilt> {
        self.as_built_and_lost().await.0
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
        match seen_now(self.running.as_ref()).await {
            Ok(Some(seen)) => Some(self.shared.showing.show(&seen.assets, seen.file)),
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(%id, "the assets the machine sees are not shown to the worker it moves to: {error:#}");
                None
            }
        }
    }

    /// As [`Self::as_built`], with the blocks the vmm says it cannot have
    /// back from the storage server, from the same answer.
    pub(super) async fn as_built_and_lost(&mut self) -> (Option<virtax_vmm::AsBuilt>, Vec<String>) {
        let Some(running) = self.running.as_mut() else {
            return (None, Vec::new());
        };
        let asked = tokio::time::timeout(ASKING, running.orders.holding(vmm::HoldingRequest {}));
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
