use std::convert::Infallible;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::http;
use tonic::{Request, Response, Status};
use virtax_cluster::ports;
use virtax_ingress::report::{Config, Dns, HereAnswer, HereRequest};
use virtax_program::testing::{Running, loopback};

type Answer<T> = Pin<Box<dyn Future<Output = T> + Send>>;

#[derive(Clone)]
struct Nodes(mpsc::Sender<HereRequest>);

impl tonic::server::NamedService for Nodes {
    const NAME: &'static str = "virtax.cluster.Nodes";
}

struct Here(mpsc::Sender<HereRequest>);

impl tonic::server::UnaryService<HereRequest> for Here {
    type Response = HereAnswer;
    type Future = Answer<Result<Response<HereAnswer>, Status>>;

    fn call(&mut self, request: Request<HereRequest>) -> Self::Future {
        let heard = self.0.clone();
        Box::pin(async move {
            heard
                .send(request.into_inner())
                .await
                .map_err(|_| Status::internal("nobody listens"))?;
            Ok(Response::new(HereAnswer {}))
        })
    }
}

impl tower::Service<http::Request<tonic::body::Body>> for Nodes {
    type Response = http::Response<tonic::body::Body>;
    type Error = Infallible;
    type Future = Answer<Result<Self::Response, Infallible>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: http::Request<tonic::body::Body>) -> Self::Future {
        let heard = self.0.clone();
        Box::pin(async move {
            assert_eq!(request.uri().path(), "/virtax.cluster.Nodes/Here");
            let mut grpc = tonic::server::Grpc::new(tonic_prost::ProstCodec::default());
            Ok(grpc.unary(Here(heard), request).await)
        })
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
            .add_service(Nodes(heard))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );

    let config = directory.path().join("ingress.toml");
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = [{{ name = "ctl-0", at = "{control}" }}]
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
            config: Some(Config {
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
