use tonic::{Request, Response, Status};
use virtax_cluster::proto::{CreateNetwork, RemoveNetwork, Removed, UpdateNetwork, change::Change};
use virtax_control_api::network::network_server::Network as Service;
use virtax_control_api::network::{
    CreateRequest, GetRequest, ListAnswer, ListRequest, RemoveAnswer, RemoveRequest, UpdateRequest,
};
use virtax_machine::proto::{Network, NoSuchNetwork, NotInAddresses};

use crate::api::{Api, Kind, new_id, now};
use crate::failure;
use crate::things::matches;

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
        if request.extern_.is_some() {
            return self.create_connected(request).await;
        }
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
            extern_: None,
            own: None,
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
        let figures = self.cluster.fabric_seen().await;
        let state = self.state();
        state
            .table::<virtax_cluster::state::Networks>()
            .get(&request.network)
            .map(|row| seen(&state, row, &figures))
            .map(Response::new)
            .ok_or_else(|| no_such_network(&request.network))
    }

    async fn list(&self, request: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        let request = request.into_inner();
        let figures = self.cluster.fabric_seen().await;
        Ok(Response::new(ListAnswer {
            networks: listed(&self.state(), &request, &figures),
        }))
    }

    async fn update(&self, request: Request<UpdateRequest>) -> Result<Response<Network>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        if let Some(change) = &request.extern_ {
            let state = self.state();
            if !virtax_cluster::rules::seventh(&state) {
                return Err(self.rules_not_agreed(&state, virtax_cluster::rules::SEVENTH));
            }
            reconnecting(change)?;
        }
        self.propose(Change::UpdateNetwork(UpdateNetwork {
            extern_: request.extern_,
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

impl Api {
    /// A network connected to a fabric: what the caller says of the fabric is
    /// judged for its form here, before anything is proposed, and the change
    /// carries the addresses the cluster gives its own machines, which its
    /// range shares none of.
    async fn create_connected(&self, request: CreateRequest) -> Result<Response<Network>, Status> {
        let state = self.state();
        if !virtax_cluster::rules::seventh(&state) {
            return Err(self.rules_not_agreed(&state, virtax_cluster::rules::SEVENTH));
        }
        drop(state);
        virtax_cluster::apply::fabric::connecting(request.extern_.as_ref())
            .map_err(failure::of_refusal)?;
        self.propose(Change::CreateNetwork(CreateNetwork {
            extern_: request.extern_,
            own: Some(self.cluster.common().addresses.as_str().to_owned()),
            id: new_id(Kind::Network)?,
            made: Some(now()),
            described: request.described,
            range: request.range,
        }))
        .await
        .map(Response::new)
    }
}

/// A change of a connected network's targets, judged for its form: each
/// list given holds at least one target, every one of them a target.
fn reconnecting(change: &virtax_machine::proto::ExternChange) -> Result<(), Status> {
    use virtax_cluster::apply::fabric::targets;
    use virtax_machine::proto::extern_change::Kind;
    use virtax_machine::proto::no_targets::Missing;
    let Some(Kind::Evpn(evpn)) = change.kind.as_ref() else {
        return Ok(());
    };
    for (given, missing) in [
        (evpn.import.as_ref(), Missing::Import),
        (evpn.export.as_ref(), Missing::Export),
    ] {
        if let Some(given) = given {
            targets(&given.targets, missing).map_err(failure::of_refusal)?;
        }
    }
    Ok(())
}

type Figures = std::collections::BTreeMap<String, virtax_cluster::fabric::Figures>;

/// A network as a caller reads it: as the state keeps it, and a connected
/// one with what the cluster's hosts last said of it: the routes from the
/// leader's figures, none until a worker has spoken of it, and the sessions
/// counted from the workers' endpoints in the state.
pub fn seen(
    state: &virtax_cluster::state::State,
    row: &virtax_cluster::proto::KeptNetwork,
    figures: &Figures,
) -> Network {
    use virtax_machine::proto::{Routes, Sessions, extern_seen::Kind};
    let mut network = virtax_cluster::state::answered(row);
    let Some(Kind::Evpn(evpn)) = network
        .extern_
        .as_mut()
        .and_then(|extern_| extern_.kind.as_mut())
    else {
        return network;
    };
    let figure = figures.get(&row.id).copied().unwrap_or_default();
    evpn.routes = Some(Routes {
        learned: figure.learned,
        announced: figure.announced,
    });
    let links = state
        .table::<virtax_cluster::state::Members>()
        .in_order()
        .filter_map(|member| member.endpoint.as_ref())
        .flat_map(|endpoint| endpoint.links.iter());
    let (up, of) = links.fold((0u32, 0u32), |(up, of), link| {
        (up.saturating_add(u32::from(link.up)), of.saturating_add(1))
    });
    evpn.sessions = Some(Sessions { up, of });
    evpn.said = figure.said.map(prost_types::Timestamp::from);
    network
}

#[cfg(test)]
mod range_tests;

#[cfg(test)]
mod seen_tests;

/// The networks a list answers, in the order they were made.
fn listed(
    state: &virtax_cluster::state::State,
    request: &ListRequest,
    figures: &Figures,
) -> Vec<Network> {
    state
        .taken_order::<virtax_cluster::state::Networks>()
        .map(|row| seen(state, row, figures))
        .filter(|network| matches(network, request.matching.as_ref()))
        .collect()
}

#[cfg(test)]
mod listed_tests;
