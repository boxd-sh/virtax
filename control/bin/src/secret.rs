use std::collections::HashMap;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tonic::{Request, Response, Status};
use virtax_cluster::proto::{
    CreateStore, NotACertificate, RemoveSecret, RemoveStore, Removed, SetAllSecrets, SetSecret,
    UpdateStore, certificate::Source, change::Change,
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

/// A value set for a secret that a certificate made elsewhere names is
/// refused before it is proposed when it holds no PEM certificate, for the
/// certificate's secret, or no PEM private key, for its key's: the pair can
/// never be shown with it. That the two go together is not asked here: they
/// are set one after the other. Of certificates that name the same secret,
/// the refusal names the pair of the one taken first.
fn certificates_take(
    state: &virtax_cluster::state::State,
    store: &str,
    name: &str,
    value: &[u8],
) -> Result<(), Status> {
    let named = |secret: Option<&SecretRef>| {
        secret.is_some_and(|secret| secret.store == store && secret.name == name)
    };
    // The first taken that refuses it names its pair in the refusal. Every
    // certificate is asked, one not numbered too (below the fifth rules).
    let certificates = state.table::<virtax_cluster::state::Certificates>();
    for kept in state.in_taken_order::<virtax_cluster::state::Certificates>(certificates.in_order())
    {
        let Some(Source::Secrets(secrets)) = kept
            .certificate
            .as_ref()
            .and_then(|certificate| certificate.source.as_ref())
        else {
            continue;
        };
        let certificate = named(secrets.certificate.as_ref()) && !holds_certificate(value);
        let key = named(secrets.key.as_ref()) && PrivateKeyDer::from_pem_slice(value).is_err();
        if certificate || key {
            return Err(failure::refused(&NotACertificate {
                certificate: secrets.certificate.clone(),
                key: secrets.key.clone(),
            }));
        }
    }
    Ok(())
}

fn holds_certificate(value: &[u8]) -> bool {
    CertificateDer::pem_slice_iter(value)
        .collect::<Result<Vec<_>, _>>()
        .is_ok_and(|certificates| !certificates.is_empty())
}

#[cfg(test)]
mod certificates_tests;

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

/// The ids of what refers to `secret` in `state`: machines, points (by the
/// environment their machine had when each was taken), certificates and
/// registry credentials. An issuer keeps its keys in the configuration and
/// never refers to a secret.
fn used_by(state: &virtax_cluster::state::State, secret: &SecretRef) -> Vec<String> {
    let named = (secret.store.clone(), secret.name.clone());
    let machines = state
        .table::<virtax_cluster::state::Machines>()
        .on::<virtax_cluster::state::MachineSecret>(&named);
    let certificates = state
        .table::<virtax_cluster::state::Certificates>()
        .on::<virtax_cluster::state::CertificateBySecret>(&named)
        .filter_map(|kept| kept.certificate.as_ref());
    let credentials = state
        .table::<virtax_cluster::state::Credentials>()
        .on::<virtax_cluster::state::CredentialBySecret>(&named)
        .filter_map(|kept| kept.credential.as_ref());
    let points = virtax_cluster::apply::points_naming(state, secret);
    let mut ids: Vec<String> = machines
        .map(|machine| machine.id.clone())
        .chain(points.map(|point| point.id.clone()))
        .chain(certificates.map(|certificate| certificate.id.clone()))
        .chain(credentials.map(|credential| credential.id.clone()))
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

fn seen(state: &virtax_cluster::state::State, store: &str, name: &str) -> SecretSeen {
    let secret = SecretRef {
        store: store.to_owned(),
        name: name.to_owned(),
    };
    let set = state
        .table::<virtax_cluster::state::Stores>()
        .get(&store.to_owned())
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
            .table::<virtax_cluster::state::Stores>()
            .get(&secret.store)
            .and_then(|kept| kept.store.as_ref())
            .is_some_and(|store| store.secrets.contains(&secret.name));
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
            .table::<virtax_cluster::state::Stores>()
            .get(&store)
            .and_then(|kept| kept.store.as_ref())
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
            .table::<virtax_cluster::state::Stores>()
            .get(&store)
            .and_then(|kept| kept.store.clone())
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
            .taken_order::<virtax_cluster::state::Stores>()
            .filter_map(|kept| kept.store.clone())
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
        let state = self.state();
        if let Some(secret) = &request.secret {
            certificates_take(&state, &secret.store, &secret.name, &request.value)?;
        }
        let sealed = self.seal(&request.value)?;
        let judged = match &request.secret {
            Some(secret) => self.judged_at_a_set(
                &state,
                &secret.store,
                &HashMap::from([(secret.name.clone(), sealed.clone())]),
            ),
            None => Vec::new(),
        };
        self.propose(Change::SetSecret(SetSecret {
            secret: request.secret,
            sealed,
            made: Some(now()),
            judged,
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
        let state = self.state();
        refused_here(virtax_cluster::apply::secrets_dropped_refused(
            &state,
            &request.store,
            request.secrets.keys().map(String::as_str),
        ))?;
        for (name, value) in &request.secrets {
            certificates_take(&state, &request.store, name, value)?;
        }
        let sealed = self.seal_all(request.secrets)?;
        let judged = self.judged_at_a_set(&state, &request.store, &sealed);
        self.propose(Change::SetAllSecrets(SetAllSecrets {
            store: request.store,
            sealed,
            made: Some(now()),
            judged,
        }))
        .await
        .map(Response::new)
    }

    async fn remove(
        &self,
        request: Request<RemoveRequest>,
    ) -> Result<Response<SecretStore>, Status> {
        crate::given::Given::given(request.get_ref())?;
        if let Some(secret) = &request.get_ref().secret {
            refused_here(virtax_cluster::apply::secret_removal_refused(
                &self.state(),
                secret,
            ))?;
        }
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
        refused_here(virtax_cluster::apply::store_removal_refused(
            &self.state(),
            &request.get_ref().store,
        ))?;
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

/// A refusal this node makes of its own before it proposes anything: what a
/// point refers to is counted as what a machine does. Below the rules that
/// count it at the change too, apply takes the change as every build before
/// did, so the refusal is this node's.
fn refused_here(refusal: Option<virtax_cluster::apply::Refusal>) -> Result<(), Status> {
    match refusal {
        Some(refusal) => Err(crate::failure::of_refusal(refusal)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod used_by_tests;
