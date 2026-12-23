use std::net::{Ipv4Addr, SocketAddr};
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::io::AsyncBufReadExt;
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::BoxStream;
use tonic::{Request, Response, Status, async_trait};
use virtax_cluster_proto::Control;
use virtax_control_api::cluster as c;
use virtax_control_api::disk as d;
use virtax_control_api::inside as i;
use virtax_machine::proto as model;

static LEADERSHIPS: AtomicUsize = AtomicUsize::new(0);
static LOGS: Mutex<Vec<Option<u32>>> = Mutex::new(Vec::new());
static READIES: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone)]
struct Fake {
    at: Ipv4Addr,
}

/// A stream that tells `told` and then ends, as a control node that stops ends every stream at once.
fn ending<T: Send + 'static>(told: Vec<T>) -> BoxStream<T> {
    Box::pin(tokio_stream::iter(told.into_iter().map(Ok)))
}

#[async_trait]
impl c::cluster_server::Cluster for Fake {
    async fn leadership(
        &self,
        _: Request<c::LeadershipRequest>,
    ) -> Result<Response<BoxStream<c::LeadershipAnswer>>, Status> {
        let n = LEADERSHIPS.fetch_add(1, Ordering::SeqCst);
        let name = format!("ctl-{n}");
        Ok(Response::new(ending(vec![c::LeadershipAnswer {
            leader: Some(Control {
                name,
                at: self.at.to_string(),
                ..Default::default()
            }),
        }])))
    }
}

#[async_trait]
impl i::inside_server::Inside for Fake {
    async fn logs(
        &self,
        request: Request<i::LogsRequest>,
    ) -> Result<Response<BoxStream<i::Line>>, Status> {
        let tail = request.into_inner().tail;
        let n = {
            let mut asked = LOGS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            asked.push(tail);
            asked.len()
        };
        let line = |text: &str| i::Line {
            line: text.to_owned(),
            ..Default::default()
        };
        let told = if n == 1 {
            vec![line("before the restart")]
        } else {
            vec![line("after the restart")]
        };
        Ok(Response::new(ending(told)))
    }
}

#[async_trait]
impl d::disk_server::Disk for Fake {
    async fn ready(
        &self,
        request: Request<d::ReadyRequest>,
    ) -> Result<Response<model::Disk>, Status> {
        if READIES.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(Status::unavailable("the control node stopped"));
        }
        Ok(Response::new(model::Disk {
            id: request.into_inner().disk,
            ready: true,
            size: 1 << 30,
            ..Default::default()
        }))
    }
}

async fn serve(last: u8) -> Ipv4Addr {
    let address = Ipv4Addr::new(127, 79, 0, last);
    let listener = TcpListener::bind(SocketAddr::from((address, 7400)))
        .await
        .expect("a loopback address to listen on");
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(c::cluster_server::ClusterServer::new(Fake { at: address }))
            .add_service(i::inside_server::InsideServer::new(Fake { at: address }))
            .add_service(d::disk_server::DiskServer::new(Fake { at: address }))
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
        .env("HOME", std::env::temp_dir().join("vx-follow-again"))
        .env("LOCALAPPDATA", std::env::temp_dir().join("vx-follow-again"))
        .env_remove("NO_COLOR")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

/// Runs vx until it has written `count` lines, then ends it.
async fn lines(api: Ipv4Addr, words: &[&str], count: usize) -> Vec<String> {
    let mut child = vx(api, words).spawn().expect("vx runs");
    let mut out = tokio::io::BufReader::new(child.stdout.take().expect("stdout")).lines();
    let mut seen = Vec::new();
    let read = async {
        while seen.len() < count {
            match out.next_line().await {
                Ok(Some(line)) => seen.push(line),
                _ => break,
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(20), read).await;
    let _ = child.kill().await;
    seen
}

#[tokio::test(flavor = "multi_thread")]
async fn the_leader_is_followed_again_when_its_stream_ends() {
    let api = serve(1).await;
    let seen = lines(api, &["cluster", "leader"], 2).await;
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert!(
        seen.iter()
            .all(|line| line.ends_with("(127.79.0.1) leads.")),
        "{seen:?}"
    );
    assert_ne!(
        seen[0], seen[1],
        "the second line is from a stream followed again: {seen:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_followed_log_goes_on_from_now_when_its_stream_ends() {
    let api = serve(2).await;
    let seen = lines(
        api,
        &["machine", "logs", "m-1", "--follow", "--tail", "5"],
        2,
    )
    .await;
    assert_eq!(seen, ["before the restart", "after the restart"]);
    let asked = LOGS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(asked[..2], [Some(5), Some(0)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disk_wait_is_asked_again_when_the_call_breaks() {
    let api = serve(3).await;
    let output = vx(api, &["disk", "wait", "d-1"])
        .output()
        .await
        .expect("vx ends");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "The disk d-1 is ready.\n"
    );
    assert_eq!(READIES.load(Ordering::SeqCst), 2);
}
