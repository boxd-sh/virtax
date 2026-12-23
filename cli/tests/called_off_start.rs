use std::net::{Ipv4Addr, SocketAddr};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncBufReadExt;
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::BoxStream;
use tonic::{Request, Response, Status, async_trait};
use virtax_cluster_proto::{Doing, LastCalledOff, Placed};
use virtax_control_api::cluster as c;
use virtax_control_api::machine as m;
use virtax_machine::proto as model;

const WHY: &str = "the point it was to carry on from has failed";

#[derive(Clone)]
struct Fake;

#[async_trait]
impl m::machine_server::Machine for Fake {
    async fn get(&self, request: Request<m::GetRequest>) -> Result<Response<Placed>, Status> {
        Ok(Response::new(Placed {
            id: request.into_inner().machine,
            name: "web".to_owned(),
            phase: model::Phase::Stopped.into(),
            wanted: model::Phase::Stopped.into(),
            called_off: Some(LastCalledOff {
                doing: Doing::Start.into(),
                why: WHY.to_owned(),
                at: Some(prost_types::Timestamp {
                    seconds: 1_798_761_600,
                    nanos: 0,
                }),
            }),
            shape: Some(model::Shape {
                cpus: 1,
                memory: 1 << 30,
                kind: model::Kind::Oci.into(),
                ..Default::default()
            }),
            ..Default::default()
        }))
    }
}

#[async_trait]
impl c::cluster_server::Cluster for Fake {
    async fn events(
        &self,
        _: Request<c::EventsRequest>,
    ) -> Result<Response<BoxStream<c::Event>>, Status> {
        let told = c::Event {
            at: 7,
            time: Some(prost_types::Timestamp {
                seconds: 1_798_761_600,
                nanos: 0,
            }),
            what: Some(c::event::What::MachineCalledOff(c::MachineCalledOff {
                machine: "m-1".to_owned(),
                doing: c::machine_called_off::Doing::Start.into(),
                why: WHY.to_owned(),
            })),
        };
        let stream = tokio_stream::StreamExt::chain(
            tokio_stream::iter(vec![Ok(told)]),
            tokio_stream::pending(),
        );
        Ok(Response::new(Box::pin(stream)))
    }
}

async fn serve(last: u8) -> Ipv4Addr {
    let address = Ipv4Addr::new(127, 78, 0, last);
    let listener = TcpListener::bind(SocketAddr::from((address, 7400)))
        .await
        .expect("a loopback address to listen on");
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(m::machine_server::MachineServer::new(Fake))
            .add_service(c::cluster_server::ClusterServer::new(Fake))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    address
}

fn vx(api: Ipv4Addr, words: &[&str]) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_vx"));
    command
        .args(words)
        .env("VIRTAX_API", api.to_string())
        .env("VIRTAX_API_KEY", "secret")
        .env("HOME", std::env::temp_dir().join("vx-called-off-start"))
        .env(
            "LOCALAPPDATA",
            std::env::temp_dir().join("vx-called-off-start"),
        )
        .env_remove("NO_COLOR")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_shows_a_start_that_was_called_off() {
    let api = serve(1).await;
    let output = vx(api, &["machine", "get", "m-1"])
        .output()
        .await
        .expect("vx ends");
    assert_eq!(output.status.code(), Some(0));
    let shown = String::from_utf8_lossy(&output.stdout);
    assert!(
        shown.contains(&format!("Called off: start, 2027-01-01 00:00:00Z: {WHY}\n")),
        "{shown}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_events_tell_of_a_start_that_was_called_off() {
    let api = serve(2).await;
    let mut child = vx(api, &["cluster", "events"]).spawn().expect("vx runs");
    let mut lines = tokio::io::BufReader::new(child.stdout.take().expect("stdout")).lines();
    let first = tokio::time::timeout(Duration::from_secs(20), lines.next_line())
        .await
        .expect("a line in time")
        .expect("a line")
        .expect("a line");
    let _ = child.kill().await;
    assert!(
        first.ends_with(&format!("machine-called-off  m-1 start called off: {WHY}")),
        "{first}"
    );
}
