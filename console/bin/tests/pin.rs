use std::net::{Ipv4Addr, SocketAddr};

use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::transport::Server;
use tonic::{Code, Request, Response, Status};
use virtax_console::{Api, Asked, Call, Token};
use virtax_control_api::disk::disk_server::{Disk as DiskService, DiskServer};
use virtax_control_api::point::point_server::{Point as PointService, PointServer};
use virtax_machine::proto::{
    Architecture, Disk, NoRoomToPin, Pinned, Point, WorkerOtherArchitecture,
};

struct Fake;

#[tonic::async_trait]
impl DiskService for Fake {
    async fn pin(
        &self,
        request: Request<virtax_control_api::disk::PinRequest>,
    ) -> Result<Response<Disk>, Status> {
        let asked = request.into_inner();
        match asked.disk.as_str() {
            "big" => Err(virtax_program::failure(
                Code::ResourceExhausted,
                "a worker's own disk has no room to keep all of it",
                "virtax.machine.NoRoomToPin",
                &NoRoomToPin {
                    worker: "wrk-0".to_owned(),
                    lacks: 1 << 30,
                },
            )),
            "arm" => Err(virtax_program::failure(
                Code::FailedPrecondition,
                "the worker is of another architecture than what is pinned",
                "virtax.machine.WorkerOtherArchitecture",
                &WorkerOtherArchitecture {
                    worker: asked.on.first().cloned().unwrap_or_default(),
                    architecture: Architecture::Arm64.into(),
                    pinned: Architecture::X8664.into(),
                },
            )),
            _ => Ok(Response::new(Disk {
                id: asked.disk,
                ready: true,
                pinned: Some(Pinned {
                    on: Vec::new(),
                    workers: u32::try_from(asked.on.len()).expect("a few workers"),
                    waiting: Some("it is being fetched".to_owned()),
                    to: asked.on,
                }),
                ..Disk::default()
            })),
        }
    }

    async fn unpin(
        &self,
        request: Request<virtax_control_api::disk::UnpinRequest>,
    ) -> Result<Response<Disk>, Status> {
        Ok(Response::new(Disk {
            id: request.into_inner().disk,
            ready: true,
            ..Disk::default()
        }))
    }
}

#[tonic::async_trait]
impl PointService for Fake {
    async fn pin(
        &self,
        request: Request<virtax_control_api::point::PinRequest>,
    ) -> Result<Response<Point>, Status> {
        Ok(Response::new(Point {
            id: request.into_inner().point,
            ready: true,
            pinned: Some(Pinned {
                on: vec!["wrk-0".to_owned(), "wrk-1".to_owned()],
                workers: 2,
                waiting: None,
                to: Vec::new(),
            }),
            ..Point::default()
        }))
    }
}

async fn fake() -> Api {
    let listener = TcpListener::bind(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0))
        .await
        .expect("a port is free");
    let at = listener.local_addr().expect("the listener has an address");
    tokio::spawn(
        Server::builder()
            .add_service(DiskServer::new(Fake))
            .add_service(PointServer::new(Fake))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    Api::new(virtax_client::reach_addresses(vec![at], None).route())
}

fn asked(area: &str, operation: &str, request: Value) -> Asked {
    Asked::parse(Call {
        area: area.to_owned(),
        operation: operation.to_owned(),
        request,
    })
    .expect("the call is one the page may make")
}

fn token() -> Token {
    Token::new("secret-token".to_owned())
}

#[tokio::test]
async fn a_disk_pinned_to_chosen_workers_says_them_and_unpinned_says_no_pin() {
    let api = fake().await;

    let pinned = api
        .ask(
            asked(
                "disk",
                "pin",
                json!({ "disk": "dsk-1", "on": ["wrk-0", "wrk-1"] }),
            ),
            Some(&token()),
        )
        .await
        .expect("the disk is pinned");
    let unpinned = api
        .ask(
            asked("disk", "unpin", json!({ "disk": "dsk-1" })),
            Some(&token()),
        )
        .await
        .expect("the disk is unpinned");

    assert_eq!(
        pinned["pinned"],
        json!({ "on": [], "to": ["wrk-0", "wrk-1"], "workers": 2, "waiting": "it is being fetched" })
    );
    assert!(unpinned.get("pinned").is_none());
}

#[tokio::test]
async fn a_point_pinned_to_every_worker_names_no_workers_it_is_pinned_to() {
    let api = fake().await;

    let pinned = api
        .ask(
            asked("point", "pin", json!({ "point": "pnt-1" })),
            Some(&token()),
        )
        .await
        .expect("the point is pinned");

    assert_eq!(
        pinned["pinned"],
        json!({ "on": ["wrk-0", "wrk-1"], "workers": 2 })
    );
}

#[tokio::test]
async fn a_pin_refused_keeps_its_class_reason_and_details() {
    let api = fake().await;

    let no_room = api
        .ask(
            asked("disk", "pin", json!({ "disk": "big" })),
            Some(&token()),
        )
        .await
        .expect_err("no room");
    let other = api
        .ask(
            asked("disk", "pin", json!({ "disk": "arm", "on": ["wrk-4"] })),
            Some(&token()),
        )
        .await
        .expect_err("another architecture");

    assert_eq!(
        no_room.to_json(),
        json!({ "failure": "exhausted", "reason": "a worker's own disk has no room to keep all of it", "worker": "wrk-0", "lacks": 1_u64 << 30 })
    );
    assert_eq!(
        other.to_json(),
        json!({ "failure": "conflict", "reason": "the worker is of another architecture than what is pinned", "worker": "wrk-4", "architecture": "arm64", "pinned": "x86-64" })
    );
}
