use std::net::SocketAddr;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{Request, Response, Status};
use virtax_cluster::ports;
use virtax_cluster::proto::nodes_server::{Nodes, NodesServer};
use virtax_cluster::proto::{Dns, HereAnswer, HereRequest, IngressConfig};
use virtax_program::testing::{Running, loopback};

struct Control(mpsc::Sender<HereRequest>);

#[tonic::async_trait]
impl Nodes for Control {
    async fn here(&self, request: Request<HereRequest>) -> Result<Response<HereAnswer>, Status> {
        self.0
            .send(request.into_inner())
            .await
            .map_err(|_| Status::internal("nobody listens"))?;
        Ok(Response::new(HereAnswer {}))
    }
}

#[tokio::test]
async fn tells_the_control_nodes_what_its_configuration_says() {
    let directory = tempfile::tempdir().unwrap();
    let control = loopback();
    let address = loopback();
    let listener = tokio::net::TcpListener::bind(SocketAddr::new(control.into(), ports::NODES))
        .await
        .unwrap();
    let (heard, mut reports) = mpsc::channel(4);
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(NodesServer::new(Control(heard)))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );

    let config = directory.path().join("ingress.toml");
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = [{{ name = "ctl-0", at = "{control}" }}]
            kek = "kek"
            node_key = "node key"
            ranges = [{{ name = "web", use = "hosts", blocks = ["198.51.100.0/28"] }}]

            [own]
            name = "ingress-0"
            at = "{address}"
            listen = "{address}"
            addresses = ["198.51.100.0/28"]
            dns = {{ address = "198.51.100.1", name = "ns1.example.test" }}
            "#
        ),
    )
    .unwrap();
    let running = Running::start(
        env!("CARGO_BIN_EXE_virtax-ingress"),
        &["--config", config.to_str().unwrap()],
    );

    let report = tokio::time::timeout(Duration::from_secs(5), reports.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        report,
        HereRequest {
            from: "ingress-0".to_owned(),
            config: Some(IngressConfig {
                addresses: vec!["198.51.100.0/28".to_owned()],
                dns: Some(Dns {
                    address: "198.51.100.1".to_owned(),
                    name: "ns1.example.test".to_owned(),
                }),
            }),
        }
    );
    assert!(running.stop().await.success());
}

#[tokio::test]
async fn does_not_start_when_it_holds_an_address_in_no_range() {
    let directory = tempfile::tempdir().unwrap();
    let address = loopback();
    let config = directory.path().join("ingress.toml");
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = []
            kek = "kek"
            node_key = "node key"
            ranges = [{{ name = "web", use = "hosts", blocks = ["198.51.100.0/28"] }}]

            [own]
            name = "ingress-0"
            at = "{address}"
            listen = "{address}"
            addresses = ["198.51.100.16/28"]
            "#
        ),
    )
    .unwrap();
    let mut running = Running::start(
        env!("CARGO_BIN_EXE_virtax-ingress"),
        &["--config", config.to_str().unwrap()],
    );
    let exited = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(status) = running.exited() {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(!exited.success());
}
