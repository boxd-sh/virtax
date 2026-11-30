use std::net::SocketAddr;

use virtax_cluster::ports;
use virtax_cluster::proto::nodes_client::NodesClient;
use virtax_cluster::proto::replica_client::ReplicaClient;
use virtax_cluster::proto::{
    LearnRequest, ProposeRequest, RestoreRequest, UsageRequest, VoteRequest,
};
use virtax_control_api::control_client::ControlClient;
use virtax_control_api::*;
use virtax_program::testing::{Running, loopback, tcp, unimplemented};

#[tokio::test]
async fn starts_answers_every_operation_unimplemented_and_stops() {
    let directory = tempfile::tempdir().unwrap();
    let address = loopback();
    let config = directory.path().join("control.toml");
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = [{{ name = "ctl-0", at = "{address}" }}]

            [own]
            name = "ctl-0"
            at = "{address}"
            listen = "{address}"
            "#
        ),
    )
    .unwrap();
    let mut running = Running::start(
        env!("CARGO_BIN_EXE_virtax-control"),
        &["--config", config.to_str().unwrap()],
    );

    let mut api =
        ControlClient::new(tcp(&mut running, SocketAddr::new(address.into(), PORT)).await);
    unimplemented(api.join(JoinRequest::default()).await);
    unimplemented(api.drain(DrainRequest::default()).await);
    unimplemented(api.leave(LeaveRequest::default()).await);
    unimplemented(api.nodes(NodesRequest::default()).await);
    unimplemented(api.machines(MachinesRequest::default()).await);
    unimplemented(api.machine(MachineRequest::default()).await);
    unimplemented(api.leadership(LeadershipRequest::default()).await);
    unimplemented(api.events(EventsRequest::default()).await);
    unimplemented(api.create(CreateRequest::default()).await);
    unimplemented(api.remove(RemoveRequest::default()).await);
    unimplemented(api.start(StartRequest::default()).await);
    unimplemented(api.stop(StopRequest::default()).await);
    unimplemented(api.pause(PauseRequest::default()).await);
    unimplemented(api.resume(ResumeRequest::default()).await);
    unimplemented(api.hibernate(HibernateRequest::default()).await);
    unimplemented(api.migrate(MigrateRequest::default()).await);

    let mut nodes =
        NodesClient::new(tcp(&mut running, SocketAddr::new(address.into(), ports::NODES)).await);
    unimplemented(nodes.propose(ProposeRequest::default()).await);
    unimplemented(nodes.usage(UsageRequest::default()).await);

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

    drop((api, nodes, replica));
    assert!(running.stop().await.success());
}
