use tonic::{Request, Response, Status};
use virtax_cluster::proto::{
    AliasAlone, CreateZone, MadeByCluster, NoSuchZone, RecordKind, RemoveZone, Removed, SetRecord,
    UnsetRecord, UpdateZone, Zone, change::Change, dns_record::By,
};
use virtax_control_api::zone::zone_server::Zone as Service;
use virtax_control_api::zone::{
    CreateRequest, GetRequest, ListAnswer, ListRequest, RemoveAnswer, RemoveRequest, SetRequest,
    UnsetRequest, UpdateRequest,
};

use crate::api::{Api, Kind, new_id, now};
use crate::failure::refused;
use crate::things::matches;

/// A caller's alias never hides what the cluster answers: it is refused on
/// a name the cluster made a record of, and at the zone's own name, whose
/// name servers' records are the cluster's. And an alias is the only record
/// of its name: an alias set where the caller has a record of another kind,
/// and a record of another kind set where the caller has an alias, are
/// refused (AliasAlone); an alias set again on its name replaces it.
fn alone(state: &virtax_cluster::state::State, request: &SetRequest) -> Result<(), Status> {
    // A zone this node does not know of yet is left for the cluster to say.
    let Some(zone) = state
        .table::<virtax_cluster::state::Zones>()
        .get(&request.zone)
    else {
        return Ok(());
    };
    let name = virtax_cluster::apply::dns_name(&request.name);
    let alias = request.kind == RecordKind::Cname as i32;
    let beside = zone.records.iter().any(|record| {
        record.name == name
            && record.by() == By::Caller
            && (record.kind == RecordKind::Cname as i32) != alias
    });
    if beside {
        return Err(refused(&AliasAlone { name }));
    }
    if !alias {
        return Ok(());
    }
    let at_top = name == virtax_cluster::apply::dns_name(&zone.domain);
    let by_cluster = zone
        .records
        .iter()
        .any(|record| record.name == name && record.by() == By::Cluster);
    match at_top || by_cluster {
        true => Err(refused(&MadeByCluster {
            name,
            kind: RecordKind::Cname as i32,
        })),
        false => Ok(()),
    }
}

#[cfg(test)]
mod alone_tests;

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
            .table::<virtax_cluster::state::Zones>()
            .get(&request.zone)
            .cloned()
            .map(Response::new)
            .ok_or_else(|| refused(&NoSuchZone { zone: request.zone }))
    }

    async fn list(&self, request: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        let request = request.into_inner();
        Ok(Response::new(ListAnswer {
            zones: self
                .state()
                .taken_order::<virtax_cluster::state::Zones>()
                .filter(|zone| matches(*zone, request.matching.as_ref()))
                .cloned()
                .collect(),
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
        alone(&self.state(), &request)?;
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
