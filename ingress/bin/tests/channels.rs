use std::net::SocketAddr;

use virtax_cluster::ports;
use virtax_cluster::proto::replica_client::ReplicaClient;
use virtax_cluster::proto::{LearnRequest, RestoreRequest, VoteRequest};
use virtax_program::testing::{Running, loopback, tcp, unimplemented};

#[tokio::test]
async fn starts_answers_every_operation_unimplemented_and_stops() {
    let directory = tempfile::tempdir().unwrap();
    let address = loopback();
    let config = directory.path().join("ingress.toml");
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = [{{ name = "ctl-0", at = "127.0.0.1" }}]
            kek = "kek"
            node_key = "node key"

            [own]
            name = "ingress-0"
            at = "{address}"
            listen = "{address}"
            addresses = []
            "#
        ),
    )
    .unwrap();
    let mut running = Running::start(
        env!("CARGO_BIN_EXE_virtax-ingress"),
        &["--config", config.to_str().unwrap()],
    );

    let mut replica = ReplicaClient::new(
        tcp(
            &mut running,
            SocketAddr::new(address.into(), ports::REPLICA),
        )
        .await,
    );
    unimplemented(replica.learn(LearnRequest::default()).await);
    unimplemented(replica.restore(RestoreRequest::default()).await);
    unimplemented(replica.vote(VoteRequest::default()).await);

    drop(replica);
    assert!(running.stop().await.success());
}
