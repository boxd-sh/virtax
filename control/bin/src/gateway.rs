use ssh_key::rand_core::OsRng;
use ssh_key::{Algorithm, HashAlg, LineEnding, PrivateKey, PublicKey};
use tonic::{Request, Response, Status};
use virtax_cluster::proto::{
    Allocation, AllowGateway, AuthorizeSshKey, CreateGateway, Gateway, NewSshKey, NoSuchGateway,
    NotAKey, PointGateway, Protocol, RemoveGateway, Removed, RevokeSshKey, Revoked, SshKey,
    UpdateGateway, change::Change, gateway::HostKey,
};
use virtax_control_api::gateway::gateway_server::Gateway as Service;
use virtax_control_api::gateway::{
    AllowRequest, AuthorizeRequest, CreateRequest, GetRequest, ListAnswer, ListRequest,
    PointRequest, RemoveAnswer, RemoveRequest, RevokeAnswer, RevokeRequest, UpdateRequest,
};
use virtax_machine::proto::Described;

use crate::api::{Api, Kind, new_id, now};
use crate::failure::refused;
use crate::range::{config, seed};
use crate::things::matches;

struct Parsed {
    key: String,
    fingerprint: String,
}

fn parsed(text: &str) -> Result<Parsed, Status> {
    let key = PublicKey::from_openssh(text.trim()).map_err(|_| refused(&NotAKey {}))?;
    Ok(Parsed {
        key: key.to_openssh().map_err(|_| refused(&NotAKey {}))?,
        fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
    })
}

fn new_key(
    text: &str,
    users: Vec<String>,
    described: Option<Described>,
) -> Result<NewSshKey, Status> {
    let Parsed { key, fingerprint } = parsed(text)?;
    Ok(NewSshKey {
        id: new_id(Kind::SshKey)?,
        made: Some(now()),
        key,
        fingerprint,
        users,
        described,
    })
}

impl Api {
    fn host_key(&self) -> Result<(HostKey, Vec<u8>), Status> {
        let private = PrivateKey::random(&mut OsRng, Algorithm::Ed25519)
            .map_err(|error| Status::internal(error.to_string()))?;
        let public = private.public_key();
        let key = public
            .to_openssh()
            .map_err(|error| Status::internal(error.to_string()))?;
        let kept = private
            .to_openssh(LineEnding::LF)
            .map_err(|error| Status::internal(error.to_string()))?;
        Ok((
            HostKey {
                key,
                fingerprint: public.fingerprint(HashAlg::Sha256).to_string(),
            },
            self.seal(kept.as_bytes())?,
        ))
    }
}

#[tonic::async_trait]
impl Service for Api {
    async fn create(&self, request: Request<CreateRequest>) -> Result<Response<Gateway>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        crate::limits::asked(request.port.as_ref())?;
        crate::limits::from(request.from.as_ref())?;
        let range = config(self.range(&request.range)?);
        let keys = request
            .keys
            .into_iter()
            .map(|key| {
                new_key(
                    &key.key,
                    key.users,
                    key.name.map(|name| Described {
                        name: Some(name),
                        ..Default::default()
                    }),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (host_key, sealed_host_key) = self.host_key()?;
        self.propose(Change::CreateGateway(CreateGateway {
            id: new_id(Kind::Gateway)?,
            made: Some(now()),
            ask: Some(Allocation {
                range: Some(range),
                protocol: Protocol::Tcp as i32,
                address: request.address,
                port: request.port,
                seed: seed(),
            }),
            to: request.to,
            from: request.from,
            keys,
            host_key: Some(host_key),
            sealed_host_key,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn get(&self, request: Request<GetRequest>) -> Result<Response<Gateway>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.state()
            .gateways
            .iter()
            .cloned()
            .filter_map(|kept| kept.gateway)
            .find(|gateway| gateway.id == request.gateway)
            .map(Response::new)
            .ok_or_else(|| {
                refused(&NoSuchGateway {
                    gateway: request.gateway,
                })
            })
    }

    async fn list(&self, request: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        Ok(Response::new(ListAnswer {
            gateways: self
                .state()
                .gateways
                .iter()
                .cloned()
                .filter_map(|kept| kept.gateway)
                .filter(|gateway| {
                    request
                        .range
                        .as_ref()
                        .is_none_or(|range| *range == gateway.range)
                })
                .filter(|gateway| {
                    request
                        .machine
                        .as_ref()
                        .is_none_or(|machine| gateway.to.as_ref() == Some(machine))
                })
                .filter(|gateway| matches(gateway, request.matching.as_ref()))
                .collect(),
        }))
    }

    async fn update(&self, request: Request<UpdateRequest>) -> Result<Response<Gateway>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::UpdateGateway(UpdateGateway {
            gateway: request.gateway,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn point(&self, request: Request<PointRequest>) -> Result<Response<Gateway>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::PointGateway(PointGateway {
            gateway: request.gateway,
            to: request.to,
        }))
        .await
        .map(Response::new)
    }

    async fn allow(&self, request: Request<AllowRequest>) -> Result<Response<Gateway>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        crate::limits::from(request.from.as_ref())?;
        self.propose(Change::AllowGateway(AllowGateway {
            gateway: request.gateway,
            from: request.from,
        }))
        .await
        .map(Response::new)
    }

    async fn authorize(
        &self,
        request: Request<AuthorizeRequest>,
    ) -> Result<Response<SshKey>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        let key = new_key(&request.key, request.users, request.described)?;
        self.propose(Change::AuthorizeSshKey(AuthorizeSshKey {
            gateway: request.gateway,
            key: Some(key),
        }))
        .await
        .map(Response::new)
    }

    async fn revoke(
        &self,
        request: Request<RevokeRequest>,
    ) -> Result<Response<RevokeAnswer>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose::<Revoked>(Change::RevokeSshKey(RevokeSshKey {
            gateway: request.gateway,
            key: request.key,
        }))
        .await
        .map(|revoked| {
            Response::new(RevokeAnswer {
                revoked: revoked.revoked,
            })
        })
    }

    async fn remove(
        &self,
        request: Request<RemoveRequest>,
    ) -> Result<Response<RemoveAnswer>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose::<Removed>(Change::RemoveGateway(RemoveGateway {
            gateway: request.gateway,
        }))
        .await
        .map(|removed| {
            Response::new(RemoveAnswer {
                removed: removed.removed,
            })
        })
    }
}
