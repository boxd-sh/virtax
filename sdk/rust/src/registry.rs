//! Registry credentials: a sign-in for one registry, which disks from private images of it are made with.

use std::collections::BTreeMap;
use std::time::SystemTime;

use virtax_client::api::registry as api;
use virtax_machine::proto as model;

use crate::Error;
use crate::client::Client;
use crate::disk::Password;
use crate::ids::CredentialId;
use crate::machine::SecretRef;
use crate::wire::{self, Describing, Matching, describing, matching, sends};

/// A registry credential, as the cluster has it. Its password is never given back.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RegistryCredential {
    /// Its id.
    pub id: CredentialId,
    /// The registry, as its images' names begin, such as `ghcr.io`.
    pub registry: String,
    /// The user it signs in as.
    pub username: String,
    /// The secret its password is read from, when it was given as one.
    pub secret: Option<SecretRef>,
    /// Its name; empty when it was given none.
    pub name: String,
    /// Its labels.
    pub labels: BTreeMap<String, String>,
    /// Its tags.
    pub tags: Vec<String>,
    /// When it was made.
    pub made: Option<SystemTime>,
}

impl RegistryCredential {
    fn from_wire(credential: model::RegistryCredential) -> Self {
        Self {
            id: credential.id.into(),
            registry: credential.registry,
            username: credential.username,
            secret: credential
                .secret
                .map(|secret| SecretRef::new(secret.store, secret.name)),
            name: credential.name,
            labels: wire::labels(credential.labels),
            tags: credential.tags,
            made: wire::time(credential.made.as_ref()),
        }
    }
}

impl Client {
    /// Making and finding registry credentials.
    #[must_use]
    pub fn registry_credentials(&self) -> RegistryCredentials {
        RegistryCredentials {
            client: self.clone(),
        }
    }

    /// One registry credential, by its id.
    #[must_use]
    pub fn registry_credential(&self, id: impl Into<CredentialId>) -> CredentialHandle {
        CredentialHandle {
            client: self.clone(),
            id: id.into(),
        }
    }
}

/// Making and finding registry credentials: [`Client::registry_credentials`].
#[derive(Clone, Debug)]
pub struct RegistryCredentials {
    client: Client,
}

impl RegistryCredentials {
    /// A sign-in for the registry, such as `ghcr.io`, as this user, with this password: written out, or a secret.
    pub fn create(
        &self,
        registry: impl Into<String>,
        username: impl Into<String>,
        password: impl Into<Password>,
    ) -> CreateCredential {
        CreateCredential {
            client: self.client.clone(),
            registry: registry.into(),
            username: username.into(),
            password: password.into(),
            described: Describing::default(),
        }
    }

    /// One registry credential.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchCredential`](crate::Missing::NoSuchCredential) when there is none of this id.
    pub async fn get(&self, id: impl Into<CredentialId>) -> Result<RegistryCredential, Error> {
        let request = api::GetRequest {
            credential: id.into().into(),
        };
        let credential = self.client.services.registry.clone().get(request).await?;
        Ok(RegistryCredential::from_wire(credential.into_inner()))
    }

    /// Every registry credential, or fewer when the list is narrowed.
    pub fn list(&self) -> ListCredentials {
        ListCredentials {
            client: self.client.clone(),
            registry: None,
            matching: Matching::default(),
        }
    }
}

/// One registry credential: [`Client::registry_credential`].
#[derive(Clone, Debug)]
pub struct CredentialHandle {
    client: Client,
    id: CredentialId,
}

impl CredentialHandle {
    /// Its id.
    #[must_use]
    pub fn id(&self) -> &CredentialId {
        &self.id
    }

    /// The credential as the cluster has it now.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchCredential`](crate::Missing::NoSuchCredential) when there is none of this id.
    pub async fn get(&self) -> Result<RegistryCredential, Error> {
        self.client.registry_credentials().get(&self.id).await
    }

    /// Changes its user, its password, or its name, labels or tags.
    pub fn update(&self) -> UpdateCredential {
        UpdateCredential {
            client: self.client.clone(),
            id: self.id.clone(),
            username: None,
            password: None,
            described: Describing::default(),
        }
    }

    /// Removes the credential.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchCredential`](crate::Missing::NoSuchCredential) when there is none of this id.
    pub async fn remove(&self) -> Result<CredentialId, Error> {
        let request = api::RemoveRequest {
            credential: self.id.clone().into(),
        };
        let removed = self
            .client
            .services
            .registry
            .clone()
            .remove(request)
            .await?;
        Ok(removed.into_inner().removed.into())
    }
}

fn create_password(password: Password) -> api::create_request::Password {
    match password {
        Password::Text(text) => api::create_request::Password::Text(text),
        Password::Secret(secret) => api::create_request::Password::Secret(secret.wire()),
    }
}

fn update_password(password: Password) -> api::update_request::Password {
    match password {
        Password::Text(text) => api::update_request::Password::Text(text),
        Password::Secret(secret) => api::update_request::Password::Secret(secret.wire()),
    }
}

/// Makes a registry credential: [`RegistryCredentials::create`].
#[derive(Clone)]
#[must_use = "a credential is made only when this is awaited"]
pub struct CreateCredential {
    client: Client,
    registry: String,
    username: String,
    password: Password,
    described: Describing,
}

impl std::fmt::Debug for CreateCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateCredential")
            .field("registry", &self.registry)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

impl CreateCredential {
    describing!();
}

sends!(CreateCredential => RegistryCredential, |this| {
    let request = api::CreateRequest {
        registry: this.registry,
        username: this.username,
        password: Some(create_password(this.password)),
        described: this.described.wire(),
    };
    let credential = this.client.services.registry.clone().create(request).await?;
    Ok(RegistryCredential::from_wire(credential.into_inner()))
});

/// Changes a registry credential: [`CredentialHandle::update`].
#[derive(Clone)]
#[must_use = "nothing changes until this is awaited"]
pub struct UpdateCredential {
    client: Client,
    id: CredentialId,
    username: Option<String>,
    password: Option<Password>,
    described: Describing,
}

impl std::fmt::Debug for UpdateCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateCredential")
            .field("id", &self.id)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

impl UpdateCredential {
    /// Signs in as this user from now on.
    pub fn username(mut self, username: impl Into<String>) -> Self {
        self.username = Some(username.into());
        self
    }

    /// With this password from now on: written out, or a secret.
    pub fn password(mut self, password: impl Into<Password>) -> Self {
        self.password = Some(password.into());
        self
    }

    describing!();
}

sends!(UpdateCredential => RegistryCredential, |this| {
    let request = api::UpdateRequest {
        credential: this.id.into(),
        username: this.username,
        password: this.password.map(update_password),
        described: this.described.wire(),
    };
    let credential = this.client.services.registry.clone().update(request).await?;
    Ok(RegistryCredential::from_wire(credential.into_inner()))
});

/// Lists registry credentials: narrow it with its methods, then `.await` it.
#[derive(Debug)]
#[must_use = "a list is asked for only when it is awaited"]
pub struct ListCredentials {
    client: Client,
    registry: Option<String>,
    matching: Matching,
}

impl ListCredentials {
    /// Only those for this registry.
    pub fn registry(mut self, registry: impl Into<String>) -> Self {
        self.registry = Some(registry.into());
        self
    }

    matching!();
}

sends!(ListCredentials => Vec<RegistryCredential>, |this| {
    let request = api::ListRequest {
        matching: this.matching.wire(),
        registry: this.registry,
    };
    let list = this.client.services.registry.clone().list(request).await?;
    Ok(list.into_inner().credentials.into_iter().map(RegistryCredential::from_wire).collect())
});
