use tonic::{Request, Response, Status};
use virtax_cluster::proto::{RemovePoint, Removed, UpdatePoint, change::Change};
use virtax_control_api::point::point_server::Point as Service;
use virtax_control_api::point::{
    GetRequest, ListAnswer, ListRequest, ReadyRequest, RemoveAnswer, RemoveRequest, UpdateRequest,
};
use virtax_machine::proto::{NoSuchPoint, Point};

use crate::api::Api;
use crate::failure;
use crate::things::matches;

fn no_such_point(point: &str) -> Status {
    failure::failure(
        tonic::Code::NotFound,
        "no such point",
        "virtax.machine.NoSuchPoint",
        &NoSuchPoint {
            point: point.to_owned(),
        },
    )
}

#[tonic::async_trait]
impl Service for Api {
    async fn get(&self, request: Request<GetRequest>) -> Result<Response<Point>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.state()
            .points
            .iter()
            .find(|point| point.id == request.point)
            .cloned()
            .map(Response::new)
            .ok_or_else(|| no_such_point(&request.point))
    }

    async fn list(&self, request: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        let points = self
            .state()
            .points
            .iter()
            .filter(|&point| request.of.as_ref().is_none_or(|of| &point.of == of))
            .filter(|&point| matches(point, request.matching.as_ref()))
            .cloned()
            .collect();
        Ok(Response::new(ListAnswer { points }))
    }

    async fn update(&self, request: Request<UpdateRequest>) -> Result<Response<Point>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::UpdatePoint(UpdatePoint {
            point: request.point,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn ready(&self, request: Request<ReadyRequest>) -> Result<Response<Point>, Status> {
        crate::given::Given::given(request.get_ref())?;
        let id = request.into_inner().point;
        self.cluster
            .repository()
            .until(
                |state| match state.points.iter().find(|point| point.id == id) {
                    None => Some(Err(no_such_point(&id))),
                    Some(point) if point.ready || point.failed.is_some() => Some(Ok(point.clone())),
                    Some(_) => None,
                },
            )
            .await
            .unwrap_or_else(|| Err(Status::unavailable("this node stopped")))
            .map(Response::new)
    }

    async fn remove(
        &self,
        request: Request<RemoveRequest>,
    ) -> Result<Response<RemoveAnswer>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose::<Removed>(Change::RemovePoint(RemovePoint {
            point: request.point,
        }))
        .await
        .map(|removed| {
            Response::new(RemoveAnswer {
                removed: removed.removed,
            })
        })
    }
}
