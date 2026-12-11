use tonic::{Request, Response, Status};
use virtax_cluster::proto::{
    CreateCredential, RemoveCredential, Removed, UpdateCredential, change::Change,
    update_credential,
};
use virtax_control_api::registry::registry_credential_server::RegistryCredential as Service;
use virtax_control_api::registry::{
    CreateRequest, GetRequest, ListAnswer, ListRequest, RemoveAnswer, RemoveRequest, UpdateRequest,
    create_request, update_request,
};
use virtax_machine::proto::{NoSuchCredential, RegistryCredential};

use crate::api::{Api, Kind, new_id, now};
use crate::failure::refused;
use crate::things::matching;

impl Api {
    fn credentials(&self) -> Vec<RegistryCredential> {
        self.state()
            .credentials
            .iter()
            .cloned()
            .filter_map(|kept| kept.credential)
            .collect()
    }
}

#[tonic::async_trait]
impl Service for Api {
    async fn create(
        &self,
        request: Request<CreateRequest>,
    ) -> Result<Response<RegistryCredential>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        let (secret, sealed) = match request.password {
            Some(create_request::Password::Text(text)) => (None, self.seal(text.as_bytes())?),
            Some(create_request::Password::Secret(secret)) => (Some(secret), Vec::new()),
            None => (None, Vec::new()),
        };
        let by = request.described.unwrap_or_default();
        let credential = RegistryCredential {
            id: new_id(Kind::Credential)?,
            registry: request.registry,
            username: request.username,
            secret,
            name: by.name.unwrap_or_default(),
            labels: by.labels.map(|labels| labels.labels).unwrap_or_default(),
            tags: by.tags.map(|tags| tags.tags).unwrap_or_default(),
            made: Some(now()),
        };
        self.propose(Change::CreateCredential(CreateCredential {
            credential: Some(credential),
            sealed,
        }))
        .await
        .map(Response::new)
    }

    async fn get(
        &self,
        request: Request<GetRequest>,
    ) -> Result<Response<RegistryCredential>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.credentials()
            .into_iter()
            .find(|credential| credential.id == request.credential)
            .map(Response::new)
            .ok_or_else(|| {
                refused(&NoSuchCredential {
                    credential: request.credential,
                })
            })
    }

    async fn list(&self, request: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        let registry = request
            .registry
            .as_deref()
            .map(virtax_cluster::apply::registry);
        let credentials = matching(&self.credentials(), request.matching.as_ref())
            .into_iter()
            .filter(|credential| {
                registry
                    .as_ref()
                    .is_none_or(|registry| credential.registry == *registry)
            })
            .collect();
        Ok(Response::new(ListAnswer { credentials }))
    }

    async fn update(
        &self,
        request: Request<UpdateRequest>,
    ) -> Result<Response<RegistryCredential>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        let password = match request.password {
            Some(update_request::Password::Text(text)) => Some(
                update_credential::Password::Sealed(self.seal(text.as_bytes())?),
            ),
            Some(update_request::Password::Secret(secret)) => {
                Some(update_credential::Password::Secret(secret))
            }
            None => None,
        };
        self.propose(Change::UpdateCredential(UpdateCredential {
            credential: request.credential,
            username: request.username,
            password,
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
        self.propose::<Removed>(Change::RemoveCredential(RemoveCredential {
            credential: request.credential,
        }))
        .await
        .map(|removed| {
            Response::new(RemoveAnswer {
                removed: removed.removed,
            })
        })
    }
}
