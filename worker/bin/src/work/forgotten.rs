use std::collections::BTreeSet;
use std::path::PathBuf;

use super::{Holding, Shared, holding, lock};
use crate::cluster::Cluster;
use crate::names::MachineId;
use crate::vmm::Processes;

impl<C: Cluster, P: Processes> Shared<C, P> {
    /// Ends each vmm on this worker that holds `id` though the worker keeps
    /// none of its own for it, and says how many it ended. A vmm the worker
    /// knows, a spare one and one built ahead are not asked; one that holds
    /// another machine is left as it is.
    pub(super) async fn end_forgotten(&self, id: &MachineId) -> usize {
        if self.gate.closed() {
            return 0;
        }
        let mut known: BTreeSet<PathBuf> = self
            .parts
            .sockets
            .read()
            .map(|sockets| sockets.values().cloned().collect())
            .unwrap_or_default();
        known.extend(lock(&self.spares).iter().cloned());
        known.extend(
            lock(&self.expecting)
                .values()
                .filter_map(|expected| expected.vmm.clone()),
        );
        let found = match std::fs::read_dir(&self.parts.paths.vmms) {
            Ok(found) => found,
            Err(error) => {
                tracing::warn!(%id, "the vmms of this worker cannot be listed: {error}");
                return 0;
            }
        };
        let sockets: Vec<PathBuf> = found
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "sock")
            })
            .filter(|path| !known.contains(path))
            .collect();
        let mut ended = 0;
        for socket in sockets {
            let mut orders = crate::vmm::orders(&socket);
            let Ok(Holding::Machine(held, ..)) = holding(&mut orders).await else {
                continue;
            };
            if held != *id {
                continue;
            }
            tracing::warn!(%id, vmm = %socket.display(), "a vmm this worker had forgotten holds the machine and its memory; it is ended");
            match self.parts.processes.end(&socket, crate::vmm::ENDING).await {
                Ok(()) => ended += 1,
                Err(error) => {
                    tracing::error!(%id, vmm = %socket.display(), "a vmm this worker had forgotten is not ended: {error:#}");
                }
            }
        }
        ended
    }
}
