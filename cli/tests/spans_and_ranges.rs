use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::Output;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use prost::Message;
use tokio::net::TcpListener;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::BoxStream;
use tonic::transport::Server;
use tonic::{Request, Response, Status};
use virtax_cluster_proto as cluster;
use virtax_control_api::{cluster as clusters, host, machine, network};
use virtax_machine::proto as model;

static NEXT: AtomicU8 = AtomicU8::new(1);

type Heard = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

#[derive(Clone, Default)]
struct Fake {
    me: String,
    heard: Heard,
}

impl Fake {
    fn hear(&self, method: &str, request: &impl Message) {
        self.heard
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((method.to_owned(), request.encode_to_vec()));
    }

    fn asked<T: Message + Default>(&self, method: &str) -> Vec<T> {
        self.heard
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(name, _)| name == method)
            .map(|(_, bytes)| T::decode(bytes.as_slice()).expect("a request"))
            .collect()
    }
}

#[tonic::async_trait]
impl clusters::cluster_server::Cluster for Fake {
    async fn leadership(
        &self,
        _: Request<clusters::LeadershipRequest>,
    ) -> Result<Response<BoxStream<clusters::LeadershipAnswer>>, Status> {
        let answer = clusters::LeadershipAnswer {
            leader: Some(cluster::Control {
                name: "control-1".into(),
                at: self.me.clone(),
                ..Default::default()
            }),
        };
        let leaders = tokio_stream::iter([Ok(answer)]).chain(tokio_stream::pending());
        Ok(Response::new(Box::pin(leaders)))
    }
}

#[tonic::async_trait]
impl network::network_server::Network for Fake {
    async fn create(
        &self,
        request: Request<network::CreateRequest>,
    ) -> Result<Response<model::Network>, Status> {
        self.hear("Network.Create", request.get_ref());
        Ok(Response::new(model::Network {
            id: "net_1".into(),
            range: request.into_inner().range,
            ..Default::default()
        }))
    }
}

#[tonic::async_trait]
impl host::host_server::Host for Fake {
    async fn create(
        &self,
        request: Request<host::CreateRequest>,
    ) -> Result<Response<cluster::Host>, Status> {
        self.hear("Host.Create", request.get_ref());
        let request = request.into_inner();
        Ok(Response::new(cluster::Host {
            id: "hst_1".into(),
            hostname: request.hostname,
            to: request.to,
            wakes: request.wakes.unwrap_or(false),
            ..Default::default()
        }))
    }
}

#[tonic::async_trait]
impl machine::machine_server::Machine for Fake {
    async fn r#move(
        &self,
        request: Request<machine::MoveRequest>,
    ) -> Result<Response<cluster::Placed>, Status> {
        self.hear("Machine.Move", request.get_ref());
        Ok(Response::new(cluster::Placed {
            id: request.into_inner().machine,
            phase: model::Phase::Running.into(),
            wanted: model::Phase::Running.into(),
            on: Some("worker-1".into()),
            moving: Some("worker-2".into()),
            ..Default::default()
        }))
    }
}

async fn serve() -> Fake {
    let at = IpAddr::V4(Ipv4Addr::new(
        127,
        74,
        0,
        NEXT.fetch_add(1, Ordering::Relaxed),
    ));
    let listener = TcpListener::bind(SocketAddr::new(at, virtax_control_api::PORT))
        .await
        .expect("the fake API binds");
    let fake = Fake {
        me: at.to_string(),
        ..Fake::default()
    };
    tokio::spawn(
        Server::builder()
            .add_service(clusters::cluster_server::ClusterServer::new(fake.clone()))
            .add_service(network::network_server::NetworkServer::new(fake.clone()))
            .add_service(host::host_server::HostServer::new(fake.clone()))
            .add_service(machine::machine_server::MachineServer::new(fake.clone()))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    fake
}

async fn vx(fake: &Fake, words: &[&str]) -> Output {
    let home = std::env::temp_dir().join(format!("vx-spans-{}-{}", fake.me, std::process::id()));
    tokio::process::Command::new(env!("CARGO_BIN_EXE_vx"))
        .args(words)
        .env("VIRTAX_API", &fake.me)
        .env("VIRTAX_API_KEY", "vxk_test")
        .env("HOME", &home)
        .env("LOCALAPPDATA", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("NO_COLOR", "1")
        .output()
        .await
        .expect("vx runs")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[tokio::test]
async fn a_move_sends_the_longest_it_may_hold_the_machine_still() {
    let fake = serve().await;
    for (word, millis) in [("50ms", 50), ("1s", 1000)] {
        let output = vx(
            &fake,
            &["machine", "move", "mch_1", "--held-still-at-most", word],
        )
        .await;
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        assert_eq!(text(&output.stdout), "The machine mch_1 is moving.\n");
        let asked = fake.asked::<machine::MoveRequest>("Machine.Move");
        assert_eq!(
            asked.last().and_then(|last| last.held_still_at_most),
            Some(millis)
        );
    }
    let output = vx(&fake, &["machine", "move", "mch_1"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let asked = fake.asked::<machine::MoveRequest>("Machine.Move");
    assert_eq!(asked.last().and_then(|last| last.held_still_at_most), None);

    let refused = vx(
        &fake,
        &["machine", "move", "mch_1", "--held-still-at-most", "50"],
    )
    .await;
    assert_eq!(refused.status.code(), Some(2));
    assert!(
        text(&refused.stderr).contains("'50' is not a short span of time"),
        "{}",
        text(&refused.stderr)
    );
}

#[tokio::test]
async fn a_network_made_with_a_range_shows_it() {
    let fake = serve().await;
    let output = vx(&fake, &["network", "create", "--range", "10.70.4.0/24"]).await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let shown = text(&output.stdout);
    assert!(shown.contains("Range: 10.70.4.0/24"), "{shown}");
    assert_eq!(
        fake.asked::<network::CreateRequest>("Network.Create")[0]
            .range
            .as_deref(),
        Some("10.70.4.0/24")
    );
    let output = vx(
        &fake,
        &["network", "create", "--range", "10.70.4.0/24", "--json"],
    )
    .await;
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert_eq!(answer["range"], "10.70.4.0/24");

    let refused = vx(&fake, &["network", "create", "--range", "not-a-block"]).await;
    assert_eq!(refused.status.code(), Some(2));
}

#[tokio::test]
async fn a_host_that_wakes_its_machine_says_so() {
    let fake = serve().await;
    let output = vx(
        &fake,
        &[
            "host",
            "create",
            "www.example.org",
            "--to",
            "mch_1:80",
            "--wakes",
        ],
    )
    .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let shown = text(&output.stdout);
    assert!(shown.contains("Wakes: yes"), "{shown}");
    let output = vx(
        &fake,
        &["host", "create", "api.example.org", "--to", "mch_1:80"],
    )
    .await;
    assert!(
        text(&output.stdout).contains("Wakes: no"),
        "{}",
        text(&output.stdout)
    );
    let asked = fake.asked::<host::CreateRequest>("Host.Create");
    assert_eq!((asked[0].wakes, asked[1].wakes), (Some(true), None));
}
