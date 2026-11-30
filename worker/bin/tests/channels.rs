use std::net::SocketAddr;

use tonic::codegen::http::uri::PathAndQuery;
use virtax_cluster::ports;
use virtax_cluster::proto::replica_client::ReplicaClient;
use virtax_cluster::proto::{LearnRequest, RestoreRequest, VoteRequest};
use virtax_program::testing::{Running, loopback, tcp, unimplemented, unix};
use virtax_storage::storage_client::StorageClient;
use virtax_storage::storage_link_client::StorageLinkClient;
use virtax_storage::{AttachRequest, DetachRequest};

#[tokio::test]
async fn the_node_starts_answers_every_operation_unimplemented_and_stops() {
    let directory = tempfile::tempdir().unwrap();
    let address = loopback();
    let config = directory.path().join("worker.toml");
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = [{{ name = "ctl-0", at = "127.0.0.1" }}]

            [own]
            name = "worker-0"
            at = "{address}"
            listen = "{address}"
            "#
        ),
    )
    .unwrap();
    let link = directory.path().join("link.sock");
    let vmms = directory.path().join("vmm");
    let mut running = Running::start(
        env!("CARGO_BIN_EXE_virtax-worker"),
        &[
            "--config",
            config.to_str().unwrap(),
            "--link",
            link.to_str().unwrap(),
            "--vmms",
            vmms.to_str().unwrap(),
        ],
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

    let peers = tcp(
        &mut running,
        SocketAddr::new(address.into(), ports::WORKERS),
    )
    .await;
    let mut grpc = tonic::client::Grpc::new(peers);
    grpc.ready().await.unwrap();
    let answer: Result<tonic::Response<()>, _> = grpc
        .unary(
            tonic::Request::new(()),
            PathAndQuery::from_static("/virtax.worker.Workers/Receive"),
            tonic_prost::ProstCodec::default(),
        )
        .await;
    unimplemented(answer);

    drop((replica, grpc));
    assert!(running.stop().await.success());
}

#[tokio::test]
async fn the_storage_server_starts_answers_every_operation_unimplemented_and_stops() {
    let directory = tempfile::tempdir().unwrap();
    let blocks = directory.path().join("blocks.sock");
    let link = directory.path().join("link.sock");
    let mut running = Running::start(
        env!("CARGO_BIN_EXE_virtax-worker"),
        &[
            "storage",
            "--blocks",
            blocks.to_str().unwrap(),
            "--link",
            link.to_str().unwrap(),
        ],
    );

    let mut storage = StorageClient::new(unix(&mut running, &blocks).await);
    unimplemented(storage.attach(AttachRequest::default()).await);
    unimplemented(storage.detach(DetachRequest::default()).await);

    let mut talk = StorageLinkClient::new(unix(&mut running, &link).await);
    unimplemented(talk.talk(tokio_stream::empty()).await);

    drop((storage, talk));
    assert!(running.stop().await.success());
    assert!(!blocks.exists() && !link.exists());
}
