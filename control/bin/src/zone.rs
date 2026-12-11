use tonic::{Request, Response, Status};
use virtax_cluster::proto::{
    CreateZone, NoSuchZone, RemoveZone, Removed, SetRecord, UnsetRecord, UpdateZone, Zone,
    change::Change,
};
use virtax_control_api::zone::zone_server::Zone as Service;
use virtax_control_api::zone::{
    CreateRequest, GetRequest, ListAnswer, ListRequest, RemoveAnswer, RemoveRequest, SetRequest,
    UnsetRequest, UpdateRequest,
};

use crate::api::{Api, Kind, new_id, now};
use crate::failure::refused;
use crate::things::matching;

#[tonic::async_trait]
impl Service for Api {
    async fn create(&self, request: Request<CreateRequest>) -> Result<Response<Zone>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::CreateZone(CreateZone {
            id: new_id(Kind::Zone)?,
            made: Some(now()),
            domain: request.domain,
            name_servers: Vec::new(),
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn get(&self, request: Request<GetRequest>) -> Result<Response<Zone>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.state()
            .zones
            .iter()
            .find(|zone| zone.id == request.zone)
            .cloned()
            .map(Response::new)
            .ok_or_else(|| refused(&NoSuchZone { zone: request.zone }))
    }

    async fn list(&self, request: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        let request = request.into_inner();
        Ok(Response::new(ListAnswer {
            zones: matching(&self.state().zones, request.matching.as_ref()),
        }))
    }

    async fn update(&self, request: Request<UpdateRequest>) -> Result<Response<Zone>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::UpdateZone(UpdateZone {
            zone: request.zone,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn set(&self, request: Request<SetRequest>) -> Result<Response<Zone>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        crate::limits::values(request.kind(), &request.values)?;
        self.propose(Change::SetRecord(SetRecord {
            zone: request.zone,
            name: request.name,
            kind: request.kind,
            values: request.values,
            ttl: request.ttl,
        }))
        .await
        .map(Response::new)
    }

    async fn unset(&self, request: Request<UnsetRequest>) -> Result<Response<Zone>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::UnsetRecord(UnsetRecord {
            zone: request.zone,
            name: request.name,
            kind: request.kind,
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
        self.propose::<Removed>(Change::RemoveZone(RemoveZone { zone: request.zone }))
            .await
            .map(|removed| {
                Response::new(RemoveAnswer {
                    removed: removed.removed,
                })
            })
    }
}
