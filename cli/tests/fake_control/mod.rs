#![allow(dead_code, reason = "each test file uses its own part of the fake")]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Output;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::BoxStream;
use tonic::transport::Server;
use tonic::{Code, Request, Response, Status};
use virtax_cluster::proto::{
    ApiKey, Control, Health, Ingress, Learner, Member, Membership, Person, Placement, Worker,
    learner,
};
use virtax_control_api::access::access_server::{Access, AccessServer};
use virtax_control_api::access::{
    CreateKeyAnswer, CreateKeyRequest, MeAnswer, MeRequest, PairAnswer, PairRequest, PairedRequest,
    Session, SignOutAnswer, SignOutRequest, me_answer,
};
use virtax_control_api::cluster::cluster_server::{Cluster, ClusterServer};
use virtax_control_api::cluster::{
    DiskReady, DrainRequest, Event, EventsRequest, LeadershipAnswer, LeadershipRequest,
    MachinePhase, NodesAnswer, NodesRequest, event,
};
use virtax_control_api::disk::disk_server::{Disk, DiskServer};
use virtax_control_api::disk::{GetRequest, ListAnswer, ListRequest, ReadyRequest};
use virtax_control_api::point::point_server::{Point, PointServer};
use virtax_machine::proto::{self as model, ImageSays, Phase, PointDisk, Shape};

pub const SECOND: i64 = 1_798_761_600;

pub fn moment(seconds: i64) -> prost_types::Timestamp {
    prost_types::Timestamp { seconds, nanos: 0 }
}

pub struct Fake {
    pub at: String,
    pub home: PathBuf,
}

#[derive(Clone)]
struct Answers {
    at: String,
}

fn control(name: &str, at: &str) -> Control {
    Control {
        name: name.to_owned(),
        at: at.to_owned(),
    }
}

fn member(kind: learner::Kind, membership: Membership, placement: Option<Placement>) -> Member {
    Member {
        node: Some(Learner { kind: Some(kind) }),
        membership: membership.into(),
        placement: placement.map(Into::into),
        health: Health::Alive.into(),
    }
}

fn worker(name: &str) -> learner::Kind {
    learner::Kind::Worker(Worker {
        name: name.to_owned(),
        at: format!("{name}.example"),
    })
}

fn missing(reason: &str, name: &str, value: &str) -> Status {
    let details = serde_json::json!({ "failure": "missing", "reason": reason, name: value });
    Status::with_details(
        Code::NotFound,
        reason,
        serde_json::to_vec(&details).unwrap_or_default().into(),
    )
}

#[tonic::async_trait]
impl Cluster for Answers {
    async fn leadership(
        &self,
        _: Request<LeadershipRequest>,
    ) -> Result<Response<BoxStream<LeadershipAnswer>>, Status> {
        let leader = LeadershipAnswer {
            leader: Some(control("c-1", &self.at)),
        };
        let leaders =
            tokio_stream::StreamExt::chain(tokio_stream::once(Ok(leader)), tokio_stream::pending());
        Ok(Response::new(Box::pin(leaders)))
    }

    async fn nodes(&self, _: Request<NodesRequest>) -> Result<Response<NodesAnswer>, Status> {
        Ok(Response::new(NodesAnswer {
            controls: vec![control("c-2", "10.0.0.2"), control("c-1", &self.at)],
            members: vec![
                member(
                    worker("w-2"),
                    Membership::Draining,
                    Some(Placement::Excluded),
                ),
                member(
                    learner::Kind::Ingress(Ingress {
                        name: "i-1".to_owned(),
                        at: "i-1.example".to_owned(),
                    }),
                    Membership::Serving,
                    None,
                ),
                member(
                    worker("w-1"),
                    Membership::Serving,
                    Some(Placement::Included),
                ),
            ],
            leader: Some("c-1".to_owned()),
        }))
    }

    async fn drain(&self, request: Request<DrainRequest>) -> Result<Response<Member>, Status> {
        let name = request.into_inner().node;
        Ok(Response::new(member(
            worker(&name),
            Membership::Draining,
            Some(Placement::Included),
        )))
    }

    async fn events(
        &self,
        request: Request<EventsRequest>,
    ) -> Result<Response<BoxStream<Event>>, Status> {
        let after = request.into_inner().after.unwrap_or(0);
        let events = vec![
            Ok(Event {
                at: after + 1,
                time: Some(moment(SECOND)),
                what: Some(event::What::MachinePhase(MachinePhase {
                    machine: "m-1".to_owned(),
                    from: Phase::Stopped.into(),
                    to: Phase::Running.into(),
                })),
            }),
            Ok(Event {
                at: after + 2,
                time: Some(moment(SECOND + 1)),
                what: Some(event::What::DiskReady(DiskReady {
                    disk: "d-1".to_owned(),
                })),
            }),
        ];
        Ok(Response::new(Box::pin(tokio_stream::iter(events))))
    }
}

pub fn disk(id: &str) -> model::Disk {
    model::Disk {
        id: id.to_owned(),
        size: 20 << 30,
        ready: true,
        frozen: false,
        says: Some(ImageSays {
            image: "docker.io/library/nginx:1.29".to_owned(),
            command: vec!["nginx".to_owned()],
            args: vec!["-g".to_owned(), "daemon off;".to_owned()],
            env: HashMap::from([("PATH".to_owned(), "/bin".to_owned())]),
            workdir: None,
            user: None,
        }),
        failed: None,
        name: "web".to_owned(),
        labels: HashMap::from([("team".to_owned(), "edge".to_owned())]),
        tags: Vec::new(),
        made: Some(moment(SECOND)),
    }
}

#[tonic::async_trait]
impl Disk for Answers {
    async fn get(&self, request: Request<GetRequest>) -> Result<Response<model::Disk>, Status> {
        match request.into_inner().disk.as_str() {
            "d-1" => Ok(Response::new(disk("d-1"))),
            other => Err(missing("no such disk", "disk", other)),
        }
    }

    async fn list(&self, _: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        Ok(Response::new(ListAnswer { disks: Vec::new() }))
    }

    async fn ready(&self, request: Request<ReadyRequest>) -> Result<Response<model::Disk>, Status> {
        let id = request.into_inner().disk;
        Ok(Response::new(model::Disk {
            ready: false,
            failed: Some("the image does not exist".to_owned()),
            says: None,
            ..disk(&id)
        }))
    }
}

#[tonic::async_trait]
impl Point for Answers {
    async fn get(
        &self,
        request: Request<virtax_control_api::point::GetRequest>,
    ) -> Result<Response<model::Point>, Status> {
        Ok(Response::new(model::Point {
            id: request.into_inner().point,
            of: "m-1".to_owned(),
            shape: Some(Shape {
                cpus: 2,
                memory: 1 << 30,
                most: None,
                kind: model::Kind::Oci.into(),
                devices: Vec::new(),
            }),
            disks: vec![PointDisk {
                name: "boot".to_owned(),
                disk: "d-7".to_owned(),
            }],
            ready: false,
            name: String::new(),
            labels: HashMap::new(),
            tags: vec!["nightly".to_owned()],
            made: Some(moment(SECOND)),
        }))
    }
}

fn person() -> Person {
    Person {
        id: "p-1".to_owned(),
        email: "ada@example.com".to_owned(),
        name: Some("Ada".to_owned()),
    }
}

#[tonic::async_trait]
impl Access for Answers {
    async fn pair(&self, request: Request<PairRequest>) -> Result<Response<PairAnswer>, Status> {
        let what = request.into_inner().what.unwrap_or_default();
        if !what.starts_with("vx") {
            return Err(Status::invalid_argument("what is asking is not vx"));
        }
        Ok(Response::new(PairAnswer {
            pairing: "pr-1".to_owned(),
            code: "ABCD-1234".to_owned(),
            at: "https://console.example/pair".to_owned(),
        }))
    }

    async fn paired(&self, request: Request<PairedRequest>) -> Result<Response<Session>, Status> {
        if request.metadata().get("authorization").is_some() {
            return Err(Status::invalid_argument("pairing carries no proof"));
        }
        Ok(Response::new(Session {
            token: "session-token".to_owned(),
            person: Some(person()),
            until: Some(moment(SECOND + 30 * 86_400)),
        }))
    }

    async fn me(&self, request: Request<MeRequest>) -> Result<Response<MeAnswer>, Status> {
        let with = match request
            .metadata()
            .get("authorization")
            .and_then(|value| value.to_str().ok())
        {
            Some("Bearer session-token") => me_answer::With::Session(true),
            _ => me_answer::With::Key("k-1".to_owned()),
        };
        Ok(Response::new(MeAnswer {
            person: Some(person()),
            with: Some(with),
        }))
    }

    async fn sign_out(
        &self,
        _: Request<SignOutRequest>,
    ) -> Result<Response<SignOutAnswer>, Status> {
        Ok(Response::new(SignOutAnswer {
            signed_out: "p-1".to_owned(),
        }))
    }

    async fn create_key(
        &self,
        request: Request<CreateKeyRequest>,
    ) -> Result<Response<CreateKeyAnswer>, Status> {
        let request = request.into_inner();
        let described = request.described.unwrap_or_default();
        Ok(Response::new(CreateKeyAnswer {
            key: Some(ApiKey {
                id: "k-2".to_owned(),
                of: "p-1".to_owned(),
                made: Some(moment(SECOND)),
                expires: request.expires,
                used: None,
                name: described.name.unwrap_or_default(),
                labels: described
                    .labels
                    .map(|labels| labels.labels)
                    .unwrap_or_default(),
                tags: described.tags.map(|tags| tags.tags).unwrap_or_default(),
            }),
            secret: "vxk_secret".to_owned(),
        }))
    }
}

pub async fn serve(at: &str) -> Fake {
    let address: SocketAddr = format!("{at}:7400").parse().expect("an address");
    let listener = TcpListener::bind(address).await.expect("a free address");
    let answers = Answers { at: at.to_owned() };
    tokio::spawn(
        Server::builder()
            .add_service(ClusterServer::new(answers.clone()))
            .add_service(DiskServer::new(answers.clone()))
            .add_service(PointServer::new(answers.clone()))
            .add_service(AccessServer::new(answers))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    let home = std::env::temp_dir().join(format!("vx-fake-{at}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("a home");
    Fake {
        at: at.to_owned(),
        home,
    }
}

impl Fake {
    pub fn command(&self, words: &[&str]) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_vx"));
        command
            .args(words)
            .env("VIRTAX_API", &self.at)
            .env("VIRTAX_API_KEY", "a-key")
            .env("HOME", &self.home)
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("NO_COLOR")
            .kill_on_drop(true);
        command
    }

    pub async fn vx(&self, words: &[&str]) -> Output {
        let run = self.command(words).output();
        tokio::time::timeout(Duration::from_secs(20), run)
            .await
            .expect("vx answers in time")
            .expect("vx runs")
    }
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("text")
}
