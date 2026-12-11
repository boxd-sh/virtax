use tonic::{Request, Response, Status};
use virtax_cluster::proto::{CreateNetwork, RemoveNetwork, Removed, UpdateNetwork, change::Change};
use virtax_control_api::network::network_server::Network as Service;
use virtax_control_api::network::{
    CreateRequest, GetRequest, ListAnswer, ListRequest, RemoveAnswer, RemoveRequest, UpdateRequest,
};
use virtax_machine::proto::{Network, NoSuchNetwork, NotInAddresses};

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

/// An IPv4 block as its first address and its size.
fn block_of(block: &str) -> Option<(u32, u32)> {
    let (address, prefix) = block.split_once('/')?;
    let address: std::net::Ipv4Addr = address.parse().ok()?;
    let prefix: u32 = prefix.parse().ok()?;
    let size = match prefix {
        32 => 1,
        1..32 => 1u32 << (32 - prefix),
        _ => return None,
    };
    Some((u32::from(address) & !(size - 1), size))
}

/// Whether `range` lies within the addresses the cluster gives machines: the
/// block `addresses` without its first two, the gateway's among them, and its
/// last. A range that cannot be read is left for the cluster to refuse.
pub fn within_addresses(range: &str, addresses: &str) -> bool {
    let (Some((first, size)), Some((block, length))) = (block_of(range), block_of(addresses))
    else {
        return true;
    };
    let lowest = u64::from(block) + 2;
    let highest = u64::from(block) + u64::from(length).saturating_sub(2);
    lowest <= u64::from(first) && u64::from(first) + u64::from(size) - 1 <= highest
}

#[tonic::async_trait]
impl Service for Api {
    async fn create(&self, request: Request<CreateRequest>) -> Result<Response<Network>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        if let Some(range) = &request.range {
            let addresses = self.cluster.common().addresses.as_str();
            if !within_addresses(range, addresses) {
                return Err(failure::failure(
                    tonic::Code::InvalidArgument,
                    "the range is not within the addresses the cluster gives machines, or holds the gateway's address",
                    "virtax.machine.NotInAddresses",
                    &NotInAddresses {
                        range: range.clone(),
                        addresses: addresses.to_owned(),
                    },
                ));
            }
        }
        self.propose(Change::CreateNetwork(CreateNetwork {
            id: new_id(Kind::Network)?,
            made: Some(now()),
            described: request.described,
            range: request.range,
        }))
        .await
        .map(Response::new)
    }

    async fn get(&self, request: Request<GetRequest>) -> Result<Response<Network>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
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
        crate::given::Given::given(&request)?;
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
        crate::given::Given::given(&request)?;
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

#[cfg(test)]
mod range_tests;
