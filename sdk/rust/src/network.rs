//! Networks: machines whose nets are on one network reach each other, and nothing on another network reaches them.

use std::collections::BTreeMap;
use std::time::SystemTime;

use virtax_client::api::network as api;
use virtax_machine::proto as model;

use crate::Error;
use crate::client::Client;
use crate::ids::NetworkId;
use crate::wire::{self, Describing, Matching, describing, matching, sends};

/// A network, as the cluster has it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Network {
    /// Its id.
    pub id: NetworkId,
    /// Its name; empty when it was given none.
    pub name: String,
    /// Its labels.
    pub labels: BTreeMap<String, String>,
    /// Its tags.
    pub tags: Vec<String>,
    /// When it was made.
    pub made: Option<SystemTime>,
}

impl Network {
    pub(crate) fn from_wire(network: model::Network) -> Self {
        Self {
            id: network.id.into(),
            name: network.name,
            labels: wire::labels(network.labels),
            tags: network.tags,
            made: wire::time(network.made.as_ref()),
        }
    }
}

impl Client {
    /// Making and finding networks.
    #[must_use]
    pub fn networks(&self) -> Networks {
        Networks {
            client: self.clone(),
        }
    }

    /// One network, by its id.
    #[must_use]
    pub fn network(&self, id: impl Into<NetworkId>) -> NetworkHandle {
        NetworkHandle {
            client: self.clone(),
            id: id.into(),
        }
    }
}

/// Making and finding networks: [`Client::networks`].
#[derive(Clone, Debug)]
pub struct Networks {
    client: Client,
}

impl Networks {
    /// A new network.
    pub fn create(&self) -> CreateNetwork {
        CreateNetwork {
            client: self.client.clone(),
            described: Describing::default(),
        }
    }

    /// One network.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchNetwork`](crate::Missing::NoSuchNetwork) when there is none of this id.
    pub async fn get(&self, id: impl Into<NetworkId>) -> Result<Network, Error> {
        let request = api::GetRequest {
            network: id.into().into(),
        };
        let network = self.client.services.network.clone().get(request).await?;
        Ok(Network::from_wire(network.into_inner()))
    }

    /// Every network, or fewer when the list is narrowed.
    pub fn list(&self) -> ListNetworks {
        ListNetworks {
            client: self.client.clone(),
            matching: Matching::default(),
        }
    }
}

/// One network: [`Client::network`].
#[derive(Clone, Debug)]
pub struct NetworkHandle {
    client: Client,
    id: NetworkId,
}

impl NetworkHandle {
    /// Its id.
    #[must_use]
    pub fn id(&self) -> &NetworkId {
        &self.id
    }

    /// The network as the cluster has it now.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchNetwork`](crate::Missing::NoSuchNetwork) when there is none of this id.
    pub async fn get(&self) -> Result<Network, Error> {
        self.client.networks().get(&self.id).await
    }

    /// Changes its name, labels or tags.
    pub fn update(&self) -> UpdateNetwork {
        UpdateNetwork {
            client: self.client.clone(),
            id: self.id.clone(),
            described: Describing::default(),
        }
    }

    /// Removes a network no machine has a net on.
    ///
    /// # Errors
    ///
    /// [`Conflict::NetworkInUse`](crate::Conflict::NetworkInUse) while machines have nets on it.
    pub async fn remove(&self) -> Result<NetworkId, Error> {
        let request = api::RemoveRequest {
            network: self.id.clone().into(),
        };
        let removed = self.client.services.network.clone().remove(request).await?;
        Ok(removed.into_inner().removed.into())
    }
}

/// Makes a network: [`Networks::create`].
#[derive(Clone, Debug)]
#[must_use = "a network is made only when this is awaited"]
pub struct CreateNetwork {
    client: Client,
    described: Describing,
}

impl CreateNetwork {
    describing!();
}

sends!(CreateNetwork => Network, |this| {
    let request = api::CreateRequest {
        described: this.described.wire(),
    };
    let network = this.client.services.network.clone().create(request).await?;
    Ok(Network::from_wire(network.into_inner()))
});

/// Changes a network's name, labels or tags: [`NetworkHandle::update`]. What is given replaces what it had, whole.
#[derive(Clone, Debug)]
#[must_use = "nothing changes until this is awaited"]
pub struct UpdateNetwork {
    client: Client,
    id: NetworkId,
    described: Describing,
}

impl UpdateNetwork {
    describing!();
}

sends!(UpdateNetwork => Network, |this| {
    let request = api::UpdateRequest {
        network: this.id.into(),
        described: this.described.wire(),
    };
    let network = this.client.services.network.clone().update(request).await?;
    Ok(Network::from_wire(network.into_inner()))
});

/// Lists networks: narrow it with its methods, then `.await` it.
#[derive(Debug)]
#[must_use = "a list is asked for only when it is awaited"]
pub struct ListNetworks {
    client: Client,
    matching: Matching,
}

impl ListNetworks {
    matching!();
}

sends!(ListNetworks => Vec<Network>, |this| {
    let request = api::ListRequest {
        matching: this.matching.wire(),
    };
    let list = this.client.services.network.clone().list(request).await?;
    Ok(list.into_inner().networks.into_iter().map(Network::from_wire).collect())
});
