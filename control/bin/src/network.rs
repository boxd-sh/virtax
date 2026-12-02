use tonic::{Request, Response, Status};
use virtax_cluster::proto::{CreateNetwork, RemoveNetwork, Removed, UpdateNetwork, change::Change};
use virtax_control_api::network::network_server::Network as Service;
use virtax_control_api::network::{
    CreateRequest, GetRequest, ListAnswer, ListRequest, RemoveAnswer, RemoveRequest, UpdateRequest,
};
use virtax_machine::proto::{Network, NoSuchNetwork};

use crate::api::{Api, Kind, new_id, now};
use crate::failure;
use crate::things::matching;

pub fn no_such_network(network: &str) -> Status {
    failure::failure(
        tonic::Code::NotFound,
        "no such network",
        "virtax.machine.NoSuchNetwork",
        &NoSuchNetwork {
            network: network.to_owned(),
        },
    )
}

#[tonic::async_trait]
impl Service for Api {
    async fn create(&self, request: Request<CreateRequest>) -> Result<Response<Network>, Status> {
        let request = request.into_inner();
        self.propose(Change::CreateNetwork(CreateNetwork {
            id: new_id(Kind::Network),
            made: Some(now()),
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn get(&self, request: Request<GetRequest>) -> Result<Response<Network>, Status> {
        let request = request.into_inner();
        self.state()
            .networks
            .iter()
            .find(|network| network.id == request.network)
            .cloned()
            .map(Response::new)
            .ok_or_else(|| no_such_network(&request.network))
    }

    async fn list(&self, request: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        let request = request.into_inner();
        Ok(Response::new(ListAnswer {
            networks: matching(&self.state().networks, request.matching.as_ref()),
        }))
    }

    async fn update(&self, request: Request<UpdateRequest>) -> Result<Response<Network>, Status> {
        let request = request.into_inner();
        self.propose(Change::UpdateNetwork(UpdateNetwork {
            network: request.network,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn remove(
        &self,
        request: Request<RemoveRequest>,
    ) -> Result<Response<RemoveAnswer>, Status> {
        let request = request.into_inner();
        self.propose::<Removed>(Change::RemoveNetwork(RemoveNetwork {
            network: request.network,
        }))
        .await
        .map(|removed| {
            Response::new(RemoveAnswer {
                removed: removed.removed,
            })
        })
    }
}
