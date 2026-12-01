use std::net::SocketAddr;

use virtax_cluster::ports;
use virtax_cluster::proto::nodes_client::NodesClient;
use virtax_cluster::proto::replica_client::ReplicaClient;
use virtax_cluster::proto::{
    LearnRequest, ProposeRequest, RestoreRequest, UsageRequest, VoteRequest,
};
use virtax_control_api::access::access_client::AccessClient;
use virtax_control_api::certificate::certificate_client::CertificateClient;
use virtax_control_api::cluster::cluster_client::ClusterClient;
use virtax_control_api::disk::disk_client::DiskClient;
use virtax_control_api::fs::fs_client::FsClient;
use virtax_control_api::gateway::gateway_client::GatewayClient;
use virtax_control_api::guest_service::guest_service_client::GuestServiceClient;
use virtax_control_api::host::host_client::HostClient;
use virtax_control_api::host_service::host_service_client::HostServiceClient;
use virtax_control_api::inside::inside_client::InsideClient;
use virtax_control_api::issuer::issuer_client::IssuerClient;
use virtax_control_api::machine::machine_client::MachineClient;
use virtax_control_api::network::network_client::NetworkClient;
use virtax_control_api::point::point_client::PointClient;
use virtax_control_api::port::port_client::PortClient;
use virtax_control_api::range::range_client::RangeClient;
use virtax_control_api::secret::secret_client::SecretClient;
use virtax_control_api::zone::zone_client::ZoneClient;
use virtax_control_api::{
    PORT, access, certificate, cluster, disk, fs, gateway, guest_service, host, host_service,
    inside, issuer, machine, network, point, port, range, secret, zone,
};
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
            ranges = []
            kek = "kek"
            node_key = "node-key"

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

    let api = tcp(&mut running, SocketAddr::new(address.into(), PORT)).await;

    let mut cluster_api = ClusterClient::new(api.clone());
    unimplemented(cluster_api.join(cluster::JoinRequest::default()).await);
    unimplemented(cluster_api.drain(cluster::DrainRequest::default()).await);
    unimplemented(
        cluster_api
            .exclude(cluster::ExcludeRequest::default())
            .await,
    );
    unimplemented(
        cluster_api
            .include(cluster::IncludeRequest::default())
            .await,
    );
    unimplemented(cluster_api.leave(cluster::LeaveRequest::default()).await);
    unimplemented(cluster_api.nodes(cluster::NodesRequest::default()).await);
    unimplemented(cluster_api.node(cluster::NodeRequest::default()).await);
    unimplemented(
        cluster_api
            .undrain(cluster::UndrainRequest::default())
            .await,
    );
    unimplemented(
        cluster_api
            .leadership(cluster::LeadershipRequest::default())
            .await,
    );
    unimplemented(cluster_api.events(cluster::EventsRequest::default()).await);

    let mut network_api = NetworkClient::new(api.clone());
    unimplemented(network_api.create(network::CreateRequest::default()).await);
    unimplemented(network_api.get(network::GetRequest::default()).await);
    unimplemented(network_api.list(network::ListRequest::default()).await);
    unimplemented(network_api.update(network::UpdateRequest::default()).await);
    unimplemented(network_api.remove(network::RemoveRequest::default()).await);

    let mut disk_api = DiskClient::new(api.clone());
    unimplemented(disk_api.create(disk::CreateRequest::default()).await);
    unimplemented(disk_api.from_image(disk::FromImageRequest::default()).await);
    unimplemented(disk_api.from_url(disk::FromUrlRequest::default()).await);
    unimplemented(disk_api.copy(disk::CopyRequest::default()).await);
    unimplemented(disk_api.grow(disk::GrowRequest::default()).await);
    unimplemented(disk_api.get(disk::GetRequest::default()).await);
    unimplemented(disk_api.list(disk::ListRequest::default()).await);
    unimplemented(disk_api.update(disk::UpdateRequest::default()).await);
    unimplemented(disk_api.ready(disk::ReadyRequest::default()).await);
    unimplemented(disk_api.remove(disk::RemoveRequest::default()).await);

    let mut machine_api = MachineClient::new(api.clone());
    unimplemented(machine_api.create(machine::CreateRequest::default()).await);
    unimplemented(machine_api.get(machine::GetRequest::default()).await);
    unimplemented(machine_api.list(machine::ListRequest::default()).await);
    unimplemented(machine_api.update(machine::UpdateRequest::default()).await);
    unimplemented(machine_api.remove(machine::RemoveRequest::default()).await);
    unimplemented(machine_api.start(machine::StartRequest::default()).await);
    unimplemented(machine_api.stop(machine::StopRequest::default()).await);
    unimplemented(machine_api.pause(machine::PauseRequest::default()).await);
    unimplemented(machine_api.resume(machine::ResumeRequest::default()).await);
    unimplemented(
        machine_api
            .hibernate(machine::HibernateRequest::default())
            .await,
    );
    unimplemented(machine_api.wake(machine::WakeRequest::default()).await);
    unimplemented(machine_api.idle(machine::IdleRequest::default()).await);
    unimplemented(
        machine_api
            .capture(machine::CaptureRequest::default())
            .await,
    );
    unimplemented(machine_api.r#move(machine::MoveRequest::default()).await);
    unimplemented(machine_api.resize(machine::ResizeRequest::default()).await);
    unimplemented(machine_api.plug(machine::PlugRequest::default()).await);
    unimplemented(machine_api.unplug(machine::UnplugRequest::default()).await);
    unimplemented(machine_api.egress(machine::EgressRequest::default()).await);
    unimplemented(
        machine_api
            .console(tokio_stream::iter(Vec::<machine::ConsoleRequest>::new()))
            .await,
    );

    let mut point_api = PointClient::new(api.clone());
    unimplemented(point_api.get(point::GetRequest::default()).await);
    unimplemented(point_api.list(point::ListRequest::default()).await);
    unimplemented(point_api.update(point::UpdateRequest::default()).await);
    unimplemented(point_api.ready(point::ReadyRequest::default()).await);
    unimplemented(point_api.remove(point::RemoveRequest::default()).await);

    let mut range_api = RangeClient::new(api.clone());
    unimplemented(range_api.get(range::GetRequest::default()).await);
    unimplemented(range_api.list(range::ListRequest::default()).await);

    let mut port_api = PortClient::new(api.clone());
    unimplemented(port_api.allocate(port::AllocateRequest::default()).await);
    unimplemented(port_api.get(port::GetRequest::default()).await);
    unimplemented(port_api.list(port::ListRequest::default()).await);
    unimplemented(port_api.update(port::UpdateRequest::default()).await);
    unimplemented(port_api.point(port::PointRequest::default()).await);
    unimplemented(port_api.allow(port::AllowRequest::default()).await);
    unimplemented(port_api.release(port::ReleaseRequest::default()).await);

    let mut gateway_api = GatewayClient::new(api.clone());
    unimplemented(gateway_api.create(gateway::CreateRequest::default()).await);
    unimplemented(gateway_api.get(gateway::GetRequest::default()).await);
    unimplemented(gateway_api.list(gateway::ListRequest::default()).await);
    unimplemented(gateway_api.update(gateway::UpdateRequest::default()).await);
    unimplemented(gateway_api.point(gateway::PointRequest::default()).await);
    unimplemented(gateway_api.allow(gateway::AllowRequest::default()).await);
    unimplemented(
        gateway_api
            .authorize(gateway::AuthorizeRequest::default())
            .await,
    );
    unimplemented(gateway_api.revoke(gateway::RevokeRequest::default()).await);
    unimplemented(gateway_api.remove(gateway::RemoveRequest::default()).await);

    let mut host_api = HostClient::new(api.clone());
    unimplemented(host_api.create(host::CreateRequest::default()).await);
    unimplemented(host_api.get(host::GetRequest::default()).await);
    unimplemented(host_api.list(host::ListRequest::default()).await);
    unimplemented(host_api.update(host::UpdateRequest::default()).await);
    unimplemented(host_api.point(host::PointRequest::default()).await);
    unimplemented(host_api.certify(host::CertifyRequest::default()).await);
    unimplemented(host_api.allow(host::AllowRequest::default()).await);
    unimplemented(
        host_api
            .proxy_protocol(host::ProxyProtocolRequest::default())
            .await,
    );
    unimplemented(host_api.ready(host::ReadyRequest::default()).await);
    unimplemented(host_api.remove(host::RemoveRequest::default()).await);

    let mut zone_api = ZoneClient::new(api.clone());
    unimplemented(zone_api.create(zone::CreateRequest::default()).await);
    unimplemented(zone_api.get(zone::GetRequest::default()).await);
    unimplemented(zone_api.list(zone::ListRequest::default()).await);
    unimplemented(zone_api.update(zone::UpdateRequest::default()).await);
    unimplemented(zone_api.set(zone::SetRequest::default()).await);
    unimplemented(zone_api.unset(zone::UnsetRequest::default()).await);
    unimplemented(zone_api.remove(zone::RemoveRequest::default()).await);

    let mut issuer_api = IssuerClient::new(api.clone());
    unimplemented(issuer_api.get(issuer::GetRequest::default()).await);
    unimplemented(issuer_api.list(issuer::ListRequest::default()).await);

    let mut certificate_api = CertificateClient::new(api.clone());
    unimplemented(
        certificate_api
            .given(certificate::GivenRequest::default())
            .await,
    );
    unimplemented(
        certificate_api
            .issue(certificate::IssueRequest::default())
            .await,
    );
    unimplemented(
        certificate_api
            .get(certificate::GetRequest::default())
            .await,
    );
    unimplemented(
        certificate_api
            .list(certificate::ListRequest::default())
            .await,
    );
    unimplemented(
        certificate_api
            .update(certificate::UpdateRequest::default())
            .await,
    );
    unimplemented(
        certificate_api
            .ready(certificate::ReadyRequest::default())
            .await,
    );
    unimplemented(
        certificate_api
            .renew(certificate::RenewRequest::default())
            .await,
    );
    unimplemented(
        certificate_api
            .remove(certificate::RemoveRequest::default())
            .await,
    );

    let mut secret_api = SecretClient::new(api.clone());
    unimplemented(
        secret_api
            .create_store(secret::CreateStoreRequest::default())
            .await,
    );
    unimplemented(
        secret_api
            .get_store(secret::GetStoreRequest::default())
            .await,
    );
    unimplemented(
        secret_api
            .list_stores(secret::ListStoresRequest::default())
            .await,
    );
    unimplemented(
        secret_api
            .update_store(secret::UpdateStoreRequest::default())
            .await,
    );
    unimplemented(secret_api.set(secret::SetRequest::default()).await);
    unimplemented(secret_api.set_all(secret::SetAllRequest::default()).await);
    unimplemented(secret_api.remove(secret::RemoveRequest::default()).await);
    unimplemented(
        secret_api
            .remove_store(secret::RemoveStoreRequest::default())
            .await,
    );

    let mut access_api = AccessClient::new(api.clone());
    unimplemented(
        access_api
            .provider(access::ProviderRequest::default())
            .await,
    );
    unimplemented(access_api.begin(access::BeginRequest::default()).await);
    unimplemented(access_api.finish(access::FinishRequest::default()).await);
    unimplemented(access_api.pair(access::PairRequest::default()).await);
    unimplemented(access_api.pairing(access::PairingRequest::default()).await);
    unimplemented(access_api.approve(access::ApproveRequest::default()).await);
    unimplemented(access_api.paired(access::PairedRequest::default()).await);
    unimplemented(access_api.me(access::MeRequest::default()).await);
    unimplemented(access_api.sign_out(access::SignOutRequest::default()).await);
    unimplemented(
        access_api
            .create_key(access::CreateKeyRequest::default())
            .await,
    );
    unimplemented(access_api.get_key(access::GetKeyRequest::default()).await);
    unimplemented(
        access_api
            .list_keys(access::ListKeysRequest::default())
            .await,
    );
    unimplemented(
        access_api
            .update_key(access::UpdateKeyRequest::default())
            .await,
    );
    unimplemented(
        access_api
            .revoke_key(access::RevokeKeyRequest::default())
            .await,
    );

    let mut host_service_api = HostServiceClient::new(api.clone());
    unimplemented(
        host_service_api
            .get(host_service::GetRequest::default())
            .await,
    );
    unimplemented(
        host_service_api
            .list(host_service::ListRequest::default())
            .await,
    );

    let mut guest_service_api = GuestServiceClient::new(api.clone());
    unimplemented(
        guest_service_api
            .get(guest_service::GetRequest::default())
            .await,
    );
    unimplemented(
        guest_service_api
            .list(guest_service::ListRequest::default())
            .await,
    );

    let mut inside_api = InsideClient::new(api.clone());
    unimplemented(
        inside_api
            .exec(tokio_stream::iter(Vec::<inside::ExecRequest>::new()))
            .await,
    );
    unimplemented(
        inside_api
            .tunnel(tokio_stream::iter(Vec::<inside::TunnelRequest>::new()))
            .await,
    );
    unimplemented(inside_api.logs(inside::LogsRequest::default()).await);
    unimplemented(
        inside_api
            .call(tokio_stream::iter(Vec::<inside::CallRequest>::new()))
            .await,
    );
    unimplemented(
        inside_api
            .environment(inside::EnvironmentRequest::default())
            .await,
    );
    unimplemented(
        inside_api
            .services(inside::ServicesRequest::default())
            .await,
    );

    let mut fs_api = FsClient::new(api.clone());
    unimplemented(fs_api.read(fs::ReadRequest::default()).await);
    unimplemented(
        fs_api
            .write(tokio_stream::iter(Vec::<fs::WriteRequest>::new()))
            .await,
    );
    unimplemented(fs_api.stat(fs::StatRequest::default()).await);
    unimplemented(fs_api.list(fs::ListRequest::default()).await);
    unimplemented(fs_api.mkdir(fs::MkdirRequest::default()).await);
    unimplemented(fs_api.remove(fs::RemoveRequest::default()).await);
    unimplemented(fs_api.rename(fs::RenameRequest::default()).await);
    unimplemented(fs_api.realpath(fs::RealpathRequest::default()).await);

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

    drop((
        cluster_api,
        network_api,
        disk_api,
        machine_api,
        point_api,
        range_api,
        port_api,
        gateway_api,
        host_api,
        zone_api,
        issuer_api,
        certificate_api,
        secret_api,
        access_api,
        host_service_api,
        guest_service_api,
        inside_api,
        fs_api,
        nodes,
        replica,
    ));
    assert!(running.stop().await.success());
}
