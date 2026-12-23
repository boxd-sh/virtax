use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use prost::Message;
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::BoxStream;
use tonic::transport::Server;
use tonic::{Code, Request, Response, Status};
use virtax_cluster_proto::Control;
use virtax_control_api::cluster::cluster_server::{Cluster, ClusterServer};
use virtax_control_api::cluster::{LeadershipAnswer, LeadershipRequest, NodesAnswer, NodesRequest};

#[derive(Clone, PartialEq, Message)]
struct Any {
    #[prost(string, tag = "1")]
    type_url: String,
    #[prost(bytes = "vec", tag = "2")]
    value: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
struct RpcStatus {
    #[prost(int32, tag = "1")]
    code: i32,
    #[prost(string, tag = "2")]
    message: String,
    #[prost(message, repeated, tag = "3")]
    details: Vec<Any>,
}

struct Leaderless {
    refusals: usize,
    asked: Arc<AtomicUsize>,
}

#[tonic::async_trait]
impl Cluster for Leaderless {
    async fn nodes(&self, _: Request<NodesRequest>) -> Result<Response<NodesAnswer>, Status> {
        if self.asked.fetch_add(1, Ordering::SeqCst) < self.refusals {
            let reason = "no control node is leading right now";
            let details = RpcStatus {
                code: Code::Unavailable as i32,
                message: reason.to_owned(),
                details: vec![Any {
                    type_url: "type.googleapis.com/virtax.cluster.NoLeader".to_owned(),
                    value: Vec::new(),
                }],
            }
            .encode_to_vec();
            return Err(Status::with_details(
                Code::Unavailable,
                reason,
                details.into(),
            ));
        }
        Ok(Response::new(NodesAnswer {
            controls: vec![Control {
                name: "c-1".to_owned(),
                at: "10.0.0.1".to_owned(),
                ..Default::default()
            }],
            members: Vec::new(),
            leader: Some("c-1".to_owned()),
        }))
    }

    async fn leadership(
        &self,
        _: Request<LeadershipRequest>,
    ) -> Result<Response<BoxStream<LeadershipAnswer>>, Status> {
        Ok(Response::new(Box::pin(tokio_stream::pending())))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn vx_says_it_waits_for_a_leader_and_then_answers() {
    let at = "127.42.0.21";
    let address: SocketAddr = format!("{at}:7400").parse().expect("an address");
    let listener = TcpListener::bind(address).await.expect("a free address");
    let asked = Arc::new(AtomicUsize::new(0));
    let fake = Leaderless {
        refusals: 2,
        asked: Arc::clone(&asked),
    };
    tokio::spawn(
        Server::builder()
            .add_service(ClusterServer::new(fake))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    let home = std::env::temp_dir().join(format!("vx-leader-{}", std::process::id()));
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_vx"))
        .args(["node", "list"])
        .env("VIRTAX_API", at)
        .env("VIRTAX_API_KEY", "a-key")
        .env("HOME", &home)
        .env("LOCALAPPDATA", &home)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .await
        .expect("vx runs");
    let stderr = String::from_utf8(output.stderr).expect("text");
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert_eq!(stderr, "│ Waiting for a leader…\n");
    assert!(
        String::from_utf8(output.stdout)
            .expect("text")
            .contains("c-1")
    );
    assert_eq!(asked.load(Ordering::SeqCst), 3);
}

/// The API comes up only once vx has said it waits for it: a refused connection takes vx a while on Windows, which
/// tries a refused one again for two seconds before it gives up, and a few milliseconds elsewhere.
#[tokio::test(flavor = "multi_thread")]
async fn vx_says_it_waits_for_the_api_and_then_answers() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt};

    let at = "127.42.0.22";
    let address: SocketAddr = format!("{at}:7400").parse().expect("an address");
    let asked = Arc::new(AtomicUsize::new(0));
    let fake = Leaderless {
        refusals: 0,
        asked: Arc::clone(&asked),
    };
    let home = std::env::temp_dir().join(format!("vx-api-{}", std::process::id()));
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_vx"))
        .args(["node", "list"])
        .env("VIRTAX_API", at)
        .env("VIRTAX_API_KEY", "a-key")
        .env("HOME", &home)
        .env("LOCALAPPDATA", &home)
        .env_remove("XDG_CONFIG_HOME")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("vx runs");
    let mut said = tokio::io::BufReader::new(child.stderr.take().expect("its errors"));
    let mut first = String::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        said.read_line(&mut first),
    )
    .await
    .expect("vx says it waits within ten seconds")
    .expect("a line");
    assert_eq!(first, "│ Waiting for the API…\n");
    let listener = TcpListener::bind(address).await.expect("a free address");
    tokio::spawn(
        Server::builder()
            .add_service(ClusterServer::new(fake))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    let mut rest = String::new();
    said.read_to_string(&mut rest).await.expect("the rest");
    let output = child.wait_with_output().await.expect("vx ends");
    assert_eq!(output.status.code(), Some(0), "{rest}");
    assert_eq!(rest, "");
    assert!(
        String::from_utf8(output.stdout)
            .expect("text")
            .contains("c-1")
    );
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}
