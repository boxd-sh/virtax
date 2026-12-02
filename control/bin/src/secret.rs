use std::collections::HashMap;

use tonic::{Request, Response, Status};
use virtax_cluster::proto::{
    CreateStore, RemoveSecret, RemoveStore, Removed, SetAllSecrets, SetSecret, UpdateStore,
    change::Change,
};
use virtax_control_api::secret::secret_server::Secret as Service;
use virtax_control_api::secret::{
    CreateStoreRequest, GetStoreRequest, ListStoresAnswer, ListStoresRequest, RemoveRequest,
    RemoveStoreAnswer, RemoveStoreRequest, SetAllRequest, SetRequest, UpdateStoreRequest,
};
use virtax_machine::proto::{NoSuchStore, SecretStore};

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
        self.propose(Change::CreateStore(CreateStore {
            id: new_id(Kind::Store),
            made: Some(now()),
            sealed: self.seal_all(request.secrets)?,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn get_store(
        &self,
        request: Request<GetStoreRequest>,
    ) -> Result<Response<SecretStore>, Status> {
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
        self.propose(Change::UpdateStore(UpdateStore {
            store: request.store,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn set(&self, request: Request<SetRequest>) -> Result<Response<SecretStore>, Status> {
        let request = request.into_inner();
        self.propose(Change::SetSecret(SetSecret {
            secret: request.secret,
            sealed: self.seal(&request.value)?,
        }))
        .await
        .map(Response::new)
    }

    async fn set_all(
        &self,
        request: Request<SetAllRequest>,
    ) -> Result<Response<SecretStore>, Status> {
        let request = request.into_inner();
        self.propose(Change::SetAllSecrets(SetAllSecrets {
            store: request.store,
            sealed: self.seal_all(request.secrets)?,
        }))
        .await
        .map(Response::new)
    }

    async fn remove(
        &self,
        request: Request<RemoveRequest>,
    ) -> Result<Response<SecretStore>, Status> {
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
