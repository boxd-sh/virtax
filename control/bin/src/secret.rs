use std::collections::HashMap;

use tonic::{Request, Response, Status};
use virtax_cluster::proto::{
    CreateStore, RemoveSecret, RemoveStore, Removed, SetAllSecrets, SetSecret, UpdateStore,
    change::Change,
};
use virtax_control_api::secret::secret_server::Secret as Service;
use virtax_control_api::secret::{
    CreateStoreRequest, GetRequest, GetStoreRequest, ListAnswer, ListRequest, ListStoresAnswer,
    ListStoresRequest, RemoveRequest, RemoveStoreAnswer, RemoveStoreRequest, SecretSeen,
    SetAllRequest, SetRequest, UpdateStoreRequest,
};
use virtax_machine::proto::{NoSuchSecret, NoSuchStore, SecretRef, SecretStore};

use crate::api::{Api, Kind, new_id, now};
use crate::failure;
use crate::things::matches;

fn no_such_store(store: &str) -> Status {
    failure::failure(
        tonic::Code::NotFound,
        "no such secret store",
        "virtax.machine.NoSuchStore",
        &NoSuchStore {
            store: store.to_owned(),
        },
    )
}

fn no_such_secret(secret: SecretRef) -> Status {
    failure::failure(
        tonic::Code::NotFound,
        "no such secret",
        "virtax.machine.NoSuchSecret",
        &NoSuchSecret {
            secret: Some(secret),
        },
    )
}

/// The ids of what refers to `secret` in `state`: machines, certificates and
/// registry credentials. An issuer keeps its keys in the configuration and
/// never refers to a secret.
fn used_by(state: &virtax_cluster::proto::State, secret: &SecretRef) -> Vec<String> {
    use virtax_cluster::proto::certificate::Source;
    use virtax_machine::proto::env_value::EnvValue;
    let machines = state.machines.iter().filter(|machine| {
        machine
            .inside
            .as_ref()
            .and_then(|inside| inside.environment.as_ref())
            .is_some_and(|environment| {
                environment.env.values().any(|value| {
                    matches!(&value.env_value, Some(EnvValue::Secret(named)) if named == secret)
                }) || environment
                    .files
                    .iter()
                    .any(|file| file.secret.as_ref() == Some(secret))
            })
    });
    let certificates = state
        .certificates
        .iter()
        .filter_map(|kept| kept.certificate.as_ref())
        .filter(|certificate| {
            matches!(&certificate.source, Some(Source::Secrets(from))
                if from.certificate.as_ref() == Some(secret) || from.key.as_ref() == Some(secret))
        });
    let credentials = state
        .credentials
        .iter()
        .filter_map(|kept| kept.credential.as_ref())
        .filter(|credential| credential.secret.as_ref() == Some(secret));
    let mut ids: Vec<String> = machines
        .map(|machine| machine.id.clone())
        .chain(certificates.map(|certificate| certificate.id.clone()))
        .chain(credentials.map(|credential| credential.id.clone()))
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

fn seen(state: &virtax_cluster::proto::State, store: &str, name: &str) -> SecretSeen {
    let secret = SecretRef {
        store: store.to_owned(),
        name: name.to_owned(),
    };
    let set = state
        .stores
        .iter()
        .find(|kept| kept.store.as_ref().is_some_and(|known| known.id == store))
        .and_then(|kept| kept.set.get(name).copied());
    SecretSeen {
        store: secret.store.clone(),
        name: secret.name.clone(),
        set,
        used_by: used_by(state, &secret),
    }
}

impl Api {
    fn seal_all(
        &self,
        secrets: HashMap<String, Vec<u8>>,
    ) -> Result<HashMap<String, Vec<u8>>, Status> {
        secrets
            .into_iter()
            .map(|(name, value)| Ok((name, self.seal(&value)?)))
            .collect()
    }
}

#[tonic::async_trait]
impl Service for Api {
    async fn create_store(
        &self,
        request: Request<CreateStoreRequest>,
    ) -> Result<Response<SecretStore>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::CreateStore(CreateStore {
            id: new_id(Kind::Store)?,
            made: Some(now()),
            sealed: self.seal_all(request.secrets)?,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn get(&self, request: Request<GetRequest>) -> Result<Response<SecretSeen>, Status> {
        crate::given::Given::given(request.get_ref())?;
        let secret = request.into_inner().secret.unwrap_or_default();
        let state = self.state();
        let known = state
            .stores
            .iter()
            .filter_map(|kept| kept.store.as_ref())
            .any(|store| store.id == secret.store && store.secrets.contains(&secret.name));
        if !known {
            return Err(no_such_secret(secret));
        }
        Ok(Response::new(seen(&state, &secret.store, &secret.name)))
    }

    async fn list(&self, request: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        crate::given::Given::given(request.get_ref())?;
        let store = request.into_inner().store;
        let state = self.state();
        let names = state
            .stores
            .iter()
            .filter_map(|kept| kept.store.as_ref())
            .find(|kept| kept.id == store)
            .map(|kept| kept.secrets.clone())
            .ok_or_else(|| no_such_store(&store))?;
        let secrets = names
            .iter()
            .map(|name| seen(&state, &store, name))
            .collect();
        Ok(Response::new(ListAnswer { secrets }))
    }

    async fn get_store(
        &self,
        request: Request<GetStoreRequest>,
    ) -> Result<Response<SecretStore>, Status> {
        crate::given::Given::given(request.get_ref())?;
        let store = request.into_inner().store;
        self.state()
            .stores
            .iter()
            .cloned()
            .filter_map(|kept| kept.store)
            .find(|kept| kept.id == store)
            .map(Response::new)
            .ok_or_else(|| no_such_store(&store))
    }

    async fn list_stores(
        &self,
        request: Request<ListStoresRequest>,
    ) -> Result<Response<ListStoresAnswer>, Status> {
        let matching = request.into_inner().matching;
        let stores = self
            .state()
            .stores
            .iter()
            .cloned()
            .filter_map(|kept| kept.store)
            .filter(|store| matches(store, matching.as_ref()))
            .collect();
        Ok(Response::new(ListStoresAnswer { stores }))
    }

    async fn update_store(
        &self,
        request: Request<UpdateStoreRequest>,
    ) -> Result<Response<SecretStore>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::UpdateStore(UpdateStore {
            store: request.store,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn set(&self, request: Request<SetRequest>) -> Result<Response<SecretStore>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::SetSecret(SetSecret {
            secret: request.secret,
            sealed: self.seal(&request.value)?,
            made: Some(now()),
        }))
        .await
        .map(Response::new)
    }

    async fn set_all(
        &self,
        request: Request<SetAllRequest>,
    ) -> Result<Response<SecretStore>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::SetAllSecrets(SetAllSecrets {
            store: request.store,
            sealed: self.seal_all(request.secrets)?,
            made: Some(now()),
        }))
        .await
        .map(Response::new)
    }

    async fn remove(
        &self,
        request: Request<RemoveRequest>,
    ) -> Result<Response<SecretStore>, Status> {
        crate::given::Given::given(request.get_ref())?;
        self.propose(Change::RemoveSecret(RemoveSecret {
            secret: request.into_inner().secret,
        }))
        .await
        .map(Response::new)
    }

    async fn remove_store(
        &self,
        request: Request<RemoveStoreRequest>,
    ) -> Result<Response<RemoveStoreAnswer>, Status> {
        crate::given::Given::given(request.get_ref())?;
        let removed: Removed = self
            .propose(Change::RemoveStore(RemoveStore {
                store: request.into_inner().store,
            }))
            .await?;
        Ok(Response::new(RemoveStoreAnswer {
            removed: removed.removed,
        }))
    }
}

#[cfg(test)]
mod used_by_tests;
