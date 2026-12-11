use tonic::{Request, Response, Status};
use virtax_cluster::proto::{
    AllocatePort, Allocation, AllowPort, NoSuchPort, PointPort, PublicPort, ReleasePort, Removed,
    UpdatePort, change::Change,
};
use virtax_control_api::port::port_server::Port as Service;
use virtax_control_api::port::{
    AllocateRequest, AllowRequest, GetRequest, ListAnswer, ListRequest, PointRequest,
    ReleaseAnswer, ReleaseRequest, UpdateRequest,
};

use crate::api::{Api, Kind, new_id, now};
use crate::failure::refused;
use crate::range::{config, seed};
use crate::things::matches;

#[tonic::async_trait]
impl Service for Api {
    async fn allocate(
        &self,
        request: Request<AllocateRequest>,
    ) -> Result<Response<PublicPort>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        crate::limits::asked(request.port.as_ref())?;
        crate::limits::pointed(request.to.as_ref().map(|to| to.port))?;
        crate::limits::from(request.from.as_ref())?;
        let range = config(self.range(&request.range)?);
        self.propose(Change::AllocatePort(AllocatePort {
            id: new_id(Kind::Port)?,
            made: Some(now()),
            ask: Some(Allocation {
                range: Some(range),
                protocol: request.protocol,
                address: request.address,
                port: request.port,
                seed: seed(),
            }),
            to: request.to,
            from: request.from,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn get(&self, request: Request<GetRequest>) -> Result<Response<PublicPort>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.state()
            .ports
            .iter()
            .find(|port| port.id == request.port)
            .cloned()
            .map(Response::new)
            .ok_or_else(|| refused(&NoSuchPort { port: request.port }))
    }

    async fn list(&self, request: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        Ok(Response::new(ListAnswer {
            ports: self
                .state()
                .ports
                .iter()
                .filter(|&port| {
                    request
                        .range
                        .as_ref()
                        .is_none_or(|range| *range == port.range)
                })
                .filter(|&port| {
                    request.machine.as_ref().is_none_or(|machine| {
                        port.to.as_ref().is_some_and(|to| to.machine == *machine)
                    })
                })
                .filter(|port| matches(*port, request.matching.as_ref()))
                .cloned()
                .collect(),
        }))
    }

    async fn update(
        &self,
        request: Request<UpdateRequest>,
    ) -> Result<Response<PublicPort>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::UpdatePort(UpdatePort {
            port: request.port,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn point(&self, request: Request<PointRequest>) -> Result<Response<PublicPort>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        crate::limits::pointed(request.to.as_ref().map(|to| to.port))?;
        self.propose(Change::PointPort(PointPort {
            port: request.port,
            to: request.to,
        }))
        .await
        .map(Response::new)
    }

    async fn allow(&self, request: Request<AllowRequest>) -> Result<Response<PublicPort>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        crate::limits::from(request.from.as_ref())?;
        self.propose(Change::AllowPort(AllowPort {
            port: request.port,
            from: request.from,
        }))
        .await
        .map(Response::new)
    }

    async fn release(
        &self,
        request: Request<ReleaseRequest>,
    ) -> Result<Response<ReleaseAnswer>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose::<Removed>(Change::ReleasePort(ReleasePort { port: request.port }))
            .await
            .map(|released| {
                Response::new(ReleaseAnswer {
                    released: released.removed,
                })
            })
    }
}
