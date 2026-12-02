use std::mem::DropGuard;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::vmm::Processes;

type Vmm<P> = (PathBuf, Arc<P>);

/// A vmm taken for a start, ended unless it is handed on as the machine's own.
pub(super) struct Taken<P: Processes>(DropGuard<Vmm<P>, fn(Vmm<P>)>);

impl<P: Processes> Taken<P> {
    pub(super) fn new(socket: PathBuf, processes: Arc<P>) -> Self {
        Self(DropGuard::new((socket, processes), left::<P>))
    }

    pub(super) fn socket(&self) -> &Path {
        &self.0.0
    }

    pub(super) fn handed(self) -> PathBuf {
        DropGuard::dismiss(self.0).0
    }

    pub(super) async fn end(self) -> anyhow::Result<()> {
        let (socket, processes) = DropGuard::dismiss(self.0);
        processes.end(&socket, crate::vmm::ENDING).await
    }
}

fn left<P: Processes>((socket, processes): Vmm<P>) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        tracing::error!(socket = %socket.display(), "a vmm taken for a start that did not finish cannot be ended: there is no runtime");
        return;
    };
    runtime.spawn(async move {
        tracing::info!(socket = %socket.display(), "a vmm taken for a start that did not finish is ended");
        if let Err(error) = processes.end(&socket, crate::vmm::ENDING).await {
            tracing::error!(socket = %socket.display(), "a vmm taken for a start that did not finish is not ended: {error:#}");
        }
    });
}
