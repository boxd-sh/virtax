//! Secrets and the stores that keep them. A secret's value is never given back.

use std::collections::BTreeMap;
use std::time::SystemTime;

use virtax_client::api::secret as api;
use virtax_machine::proto as model;

use crate::Error;
use crate::client::Client;
use crate::ids::StoreId;
use crate::machine::SecretRef;
use crate::wire::{self, Describing, Matching, describing, matching, sends};

/// Secrets kept together, as the cluster has them: their names, never their values.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SecretStore {
    /// Its id.
    pub id: StoreId,
    /// The names of the secrets in it.
    pub secrets: Vec<String>,
    /// Its name; empty when it was given none.
    pub name: String,
    /// Its labels.
    pub labels: BTreeMap<String, String>,
    /// Its tags.
    pub tags: Vec<String>,
    /// When it was made.
    pub made: Option<SystemTime>,
}

impl SecretStore {
    fn from_wire(store: model::SecretStore) -> Self {
        Self {
            id: store.id.into(),
            secrets: store.secrets,
            name: store.name,
            labels: wire::labels(store.labels),
            tags: store.tags,
            made: wire::time(store.made.as_ref()),
        }
    }
}

/// What the cluster says of one secret: when it was set and what refers to it. Never its value.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Secret {
    /// The store it is in.
    pub store: StoreId,
    /// Its name in the store.
    pub name: String,
    /// When its value was last set, once the cluster keeps that.
    pub set: Option<SystemTime>,
    /// The ids of what refers to it now: machines, certificates, issuers and registry credentials.
    pub used_by: Vec<String>,
}

impl Secret {
    fn from_wire(seen: api::SecretSeen) -> Self {
        Self {
            store: seen.store.into(),
            name: seen.name,
            set: wire::time(seen.set.as_ref()),
            used_by: seen.used_by,
        }
    }
}

fn values<N: Into<String>, V: AsRef<[u8]>>(
    secrets: impl IntoIterator<Item = (N, V)>,
) -> std::collections::HashMap<String, Vec<u8>> {
    secrets
        .into_iter()
        .map(|(name, value)| (name.into(), value.as_ref().to_vec()))
        .collect()
}

impl Client {
    /// Secrets and their stores.
    #[must_use]
    pub fn secrets(&self) -> Secrets {
        Secrets {
            client: self.clone(),
        }
    }

    /// One store of secrets, by its id.
    #[must_use]
    pub fn store(&self, id: impl Into<StoreId>) -> StoreHandle {
        StoreHandle {
            client: self.clone(),
            id: id.into(),
        }
    }
}

/// Secrets and their stores: [`Client::secrets`].
#[derive(Clone, Debug)]
pub struct Secrets {
    client: Client,
}

impl Secrets {
    /// A new store, with the secrets given to it.
    pub fn create_store(&self) -> CreateStore {
        CreateStore {
            client: self.client.clone(),
            secrets: std::collections::HashMap::new(),
            described: Describing::default(),
        }
    }

    /// One store.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchStore`](crate::Missing::NoSuchStore) when there is none of this id.
    pub async fn get_store(&self, id: impl Into<StoreId>) -> Result<SecretStore, Error> {
        let request = api::GetStoreRequest {
            store: id.into().into(),
        };
        let store = self
            .client
            .services
            .secret
            .clone()
            .get_store(request)
            .await?;
        Ok(SecretStore::from_wire(store.into_inner()))
    }

    /// Every store, or fewer when the list is narrowed.
    pub fn list_stores(&self) -> ListStores {
        ListStores {
            client: self.client.clone(),
            matching: Matching::default(),
        }
    }

    /// When a secret was set and what refers to it; never its value.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchSecret`](crate::Missing::NoSuchSecret) when there is no such secret.
    pub async fn get(&self, secret: &SecretRef) -> Result<Secret, Error> {
        let request = api::GetRequest {
            secret: Some(secret.clone().wire()),
        };
        let seen = self.client.services.secret.clone().get(request).await?;
        Ok(Secret::from_wire(seen.into_inner()))
    }

    /// The same of every secret in the store.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchStore`](crate::Missing::NoSuchStore) when there is none of this id.
    pub async fn list(&self, store: impl Into<StoreId>) -> Result<Vec<Secret>, Error> {
        let request = api::ListRequest {
            store: store.into().into(),
        };
        let list = self.client.services.secret.clone().list(request).await?;
        Ok(list
            .into_inner()
            .secrets
            .into_iter()
            .map(Secret::from_wire)
            .collect())
    }
}

/// One store of secrets: [`Client::store`].
#[derive(Clone, Debug)]
pub struct StoreHandle {
    client: Client,
    id: StoreId,
}

impl StoreHandle {
    /// Its id.
    #[must_use]
    pub fn id(&self) -> &StoreId {
        &self.id
    }

    /// A reference to the secret of this name in the store, for a machine's environment or a certificate.
    #[must_use]
    pub fn secret(&self, name: impl Into<String>) -> SecretRef {
        SecretRef::new(self.id.clone(), name)
    }

    /// The store as the cluster has it now.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchStore`](crate::Missing::NoSuchStore) when there is none of this id.
    pub async fn get(&self) -> Result<SecretStore, Error> {
        self.client.secrets().get_store(&self.id).await
    }

    /// Changes its name, labels or tags.
    pub fn update(&self) -> UpdateStore {
        UpdateStore {
            client: self.client.clone(),
            id: self.id.clone(),
            described: Describing::default(),
        }
    }

    /// Sets a secret's value, making it or replacing it.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchStore`](crate::Missing::NoSuchStore) when there is none of this id.
    pub async fn set(
        &self,
        name: impl Into<String>,
        value: impl AsRef<[u8]>,
    ) -> Result<SecretStore, Error> {
        let request = api::SetRequest {
            secret: Some(self.secret(name).wire()),
            value: value.as_ref().to_vec(),
        };
        let store = self.client.services.secret.clone().set(request).await?;
        Ok(SecretStore::from_wire(store.into_inner()))
    }

    /// Makes the store hold exactly these secrets; any other secret in it goes.
    ///
    /// # Errors
    ///
    /// [`Conflict::SecretInUse`](crate::Conflict::SecretInUse) when a secret that would go is still referred to.
    pub async fn set_all<N: Into<String>, V: AsRef<[u8]>>(
        &self,
        secrets: impl IntoIterator<Item = (N, V)>,
    ) -> Result<SecretStore, Error> {
        let request = api::SetAllRequest {
            store: self.id.clone().into(),
            secrets: values(secrets),
        };
        let store = self.client.services.secret.clone().set_all(request).await?;
        Ok(SecretStore::from_wire(store.into_inner()))
    }

    /// Removes a secret that nothing refers to.
    ///
    /// # Errors
    ///
    /// [`Conflict::SecretInUse`](crate::Conflict::SecretInUse) while something still refers to it.
    pub async fn remove(&self, name: impl Into<String>) -> Result<SecretStore, Error> {
        let request = api::RemoveRequest {
            secret: Some(self.secret(name).wire()),
        };
        let store = self.client.services.secret.clone().remove(request).await?;
        Ok(SecretStore::from_wire(store.into_inner()))
    }

    /// Removes the store, none of whose secrets anything refers to.
    ///
    /// # Errors
    ///
    /// [`Conflict::StoreInUse`](crate::Conflict::StoreInUse) while something still refers to one.
    pub async fn remove_store(&self) -> Result<StoreId, Error> {
        let request = api::RemoveStoreRequest {
            store: self.id.clone().into(),
        };
        let removed = self
            .client
            .services
            .secret
            .clone()
            .remove_store(request)
            .await?;
        Ok(removed.into_inner().removed.into())
    }
}

/// Makes a store: [`Secrets::create_store`].
#[derive(Clone)]
#[must_use = "a store is made only when this is awaited"]
pub struct CreateStore {
    client: Client,
    secrets: std::collections::HashMap<String, Vec<u8>>,
    described: Describing,
}

impl std::fmt::Debug for CreateStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateStore")
            .field("secrets", &self.secrets.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl CreateStore {
    /// With this secret.
    pub fn secret(mut self, name: impl Into<String>, value: impl AsRef<[u8]>) -> Self {
        self.secrets.insert(name.into(), value.as_ref().to_vec());
        self
    }

    describing!();
}

sends!(CreateStore => SecretStore, |this| {
    let request = api::CreateStoreRequest {
        secrets: this.secrets,
        described: this.described.wire(),
    };
    let store = this.client.services.secret.clone().create_store(request).await?;
    Ok(SecretStore::from_wire(store.into_inner()))
});

/// Changes a store's name, labels or tags: [`StoreHandle::update`].
#[derive(Clone, Debug)]
#[must_use = "nothing changes until this is awaited"]
pub struct UpdateStore {
    client: Client,
    id: StoreId,
    described: Describing,
}

impl UpdateStore {
    describing!();
}

sends!(UpdateStore => SecretStore, |this| {
    let request = api::UpdateStoreRequest {
        store: this.id.into(),
        described: this.described.wire(),
    };
    let store = this.client.services.secret.clone().update_store(request).await?;
    Ok(SecretStore::from_wire(store.into_inner()))
});

/// Lists stores: narrow it with its methods, then `.await` it.
#[derive(Debug)]
#[must_use = "a list is asked for only when it is awaited"]
pub struct ListStores {
    client: Client,
    matching: Matching,
}

impl ListStores {
    matching!();
}

sends!(ListStores => Vec<SecretStore>, |this| {
    let request = api::ListStoresRequest {
        matching: this.matching.wire(),
    };
    let list = this.client.services.secret.clone().list_stores(request).await?;
    Ok(list.into_inner().stores.into_iter().map(SecretStore::from_wire).collect())
});
