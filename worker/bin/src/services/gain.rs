use std::path::Path;

use virtax_vmm as vmm;

use super::guest::SERVICES;
use crate::vmm::Orders;

const ALREADY_THERE: &str = "virtax.vmm.AlreadyThere";

/// Adds a guest service's part of the assets, `root`, to the assets of the
/// machine of `orders` in one order: the tree `root/services` under
/// `services`, which merges with what the assets have there. Says whether it
/// was added now; a service whose files are there already is left as it is.
pub async fn gain(orders: &mut Orders, root: &Path) -> anyhow::Result<bool> {
    let tree = root.join(SERVICES);
    let answer = orders
        .gain(vmm::GainRequest {
            file: tree.display().to_string(),
            at: SERVICES.to_owned(),
        })
        .await;
    match answer {
        Ok(_) => Ok(true),
        Err(status)
            if virtax_program::failure_detail::<vmm::AlreadyThere>(&status, ALREADY_THERE)
                .is_some() =>
        {
            Ok(false)
        }
        Err(status) => Err(anyhow::anyhow!(
            "{} could not be gained: {}",
            tree.display(),
            status.message()
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex};

    use tokio_util::sync::CancellationToken;
    use tonic::{Request, Response, Status};
    use vmm::vmm_server::{Vmm, VmmServer};

    use super::*;

    #[derive(Clone, Default)]
    struct Gaining(Arc<Mutex<BTreeSet<(String, String)>>>);

    #[tonic::async_trait]
    impl Vmm for Gaining {
        async fn gain(
            &self,
            request: Request<vmm::GainRequest>,
        ) -> Result<Response<vmm::Busy>, Status> {
            let request = request.into_inner();
            if !self
                .0
                .lock()
                .unwrap()
                .insert((request.file.clone(), request.at.clone()))
            {
                return Err(virtax_program::failure(
                    tonic::Code::FailedPrecondition,
                    "already there",
                    ALREADY_THERE,
                    &vmm::AlreadyThere { at: request.at },
                ));
            }
            Ok(Response::new(vmm::Busy::default()))
        }
    }

    #[tokio::test]
    async fn a_services_part_is_gained_in_one_order_and_gaining_it_again_changes_nothing() {
    crate::probe_log();
        let part = tempfile::tempdir().unwrap();
        let socket = tempfile::tempdir().unwrap();
        let at = socket.path().join("vmm.sock");
        let gaining = Gaining::default();
        let stop = CancellationToken::new();
        let (serving, until) = (at.clone(), stop.clone());
        let server = VmmServer::new(gaining.clone());
        tokio::spawn(async move {
            virtax_program::serve_unix(
                tonic::transport::Server::builder().add_service(server),
                &serving,
                until,
            )
            .await
        });
        let mut orders = crate::vmm::connect(&at).await.unwrap();
        assert!(gain(&mut orders, part.path()).await.unwrap());
        assert_eq!(
            gaining
                .0
                .lock()
                .unwrap()
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            [(
                part.path().join("services").display().to_string(),
                "services".to_owned()
            )]
        );
        assert!(!gain(&mut orders, part.path()).await.unwrap());
        stop.cancel();
    }
}
