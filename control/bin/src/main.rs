use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use tonic::transport::{Channel, Server};
use virtax_cluster::proto::replica_client::ReplicaClient;
use virtax_cluster::{Cluster, Configuration, Control, Node, ports};
use virtax_control_api::access::access_server::{self, AccessServer};
use virtax_control_api::certificate::certificate_server::{self, CertificateServer};
use virtax_control_api::cluster::cluster_server::{self, ClusterServer};
use virtax_control_api::disk::disk_server::{self, DiskServer};
use virtax_control_api::fs::fs_server::{self, FsServer};
use virtax_control_api::gateway::gateway_server::{self, GatewayServer};
use virtax_control_api::guest_service::guest_service_server::{self, GuestServiceServer};
use virtax_control_api::host::host_server::{self, HostServer};
use virtax_control_api::host_service::host_service_server::{self, HostServiceServer};
use virtax_control_api::inside::inside_server::{self, InsideServer};
use virtax_control_api::issuer::issuer_server::{self, IssuerServer};
use virtax_control_api::machine::machine_server::{self, MachineServer};
use virtax_control_api::network::network_server::{self, NetworkServer};
use virtax_control_api::point::point_server::{self, PointServer};
use virtax_control_api::port::port_server::{self, PortServer};
use virtax_control_api::range::range_server::{self, RangeServer};
use virtax_control_api::secret::secret_server::{self, SecretServer};
use virtax_control_api::zone::zone_server::{self, ZoneServer};

#[derive(Parser)]
struct Flags {
    #[arg(long)]
    config: PathBuf,
}

#[derive(Clone)]
#[expect(dead_code, reason = "no operation of the control API is built yet")]
struct Api {
    cluster: Arc<Cluster>,
    replicas: Vec<ReplicaClient<Channel>>,
}

impl cluster_server::Cluster for Api {}
impl network_server::Network for Api {}
impl disk_server::Disk for Api {}
impl machine_server::Machine for Api {}
impl point_server::Point for Api {}
impl range_server::Range for Api {}
impl port_server::Port for Api {}
impl gateway_server::Gateway for Api {}
impl host_server::Host for Api {}
impl zone_server::Zone for Api {}
impl issuer_server::Issuer for Api {}
impl certificate_server::Certificate for Api {}
impl secret_server::Secret for Api {}
impl access_server::Access for Api {}
impl host_service_server::HostService for Api {}
impl guest_service_server::GuestService for Api {}
impl inside_server::Inside for Api {}
impl fs_server::Fs for Api {}

#[tokio::main]
async fn main() -> ExitCode {
    virtax_program::logs();
    match run(Flags::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(flags: Flags) -> anyhow::Result<()> {
    let Configuration { common, own } = Configuration::load(&flags.config)?;
    let node = Node::Control(Control {
        name: own.name,
        at: own.at,
    });
    let cluster = Cluster::new(node, common)?;
    let replicas = cluster
        .controls()
        .iter()
        .filter(|control| &control.name != cluster.node().name())
        .map(|control| {
            virtax_program::tcp_channel(control.at.as_str(), ports::REPLICA).map(ReplicaClient::new)
        })
        .collect::<Result<_, _>>()?;
    let replica = cluster.replica();
    let api = Api {
        cluster: Arc::new(cluster),
        replicas,
    };

    let stop = virtax_program::stop_on_signals()?;
    tokio::try_join!(
        virtax_program::serve_tcp(
            Server::builder()
                .add_service(ClusterServer::new(api.clone()))
                .add_service(NetworkServer::new(api.clone()))
                .add_service(DiskServer::new(api.clone()))
                .add_service(MachineServer::new(api.clone()))
                .add_service(PointServer::new(api.clone()))
                .add_service(RangeServer::new(api.clone()))
                .add_service(PortServer::new(api.clone()))
                .add_service(GatewayServer::new(api.clone()))
                .add_service(HostServer::new(api.clone()))
                .add_service(ZoneServer::new(api.clone()))
                .add_service(IssuerServer::new(api.clone()))
                .add_service(CertificateServer::new(api.clone()))
                .add_service(SecretServer::new(api.clone()))
                .add_service(AccessServer::new(api.clone()))
                .add_service(HostServiceServer::new(api.clone()))
                .add_service(GuestServiceServer::new(api.clone()))
                .add_service(InsideServer::new(api.clone()))
                .add_service(FsServer::new(api)),
            SocketAddr::new(own.listen, virtax_control_api::PORT),
            stop.clone(),
        ),
        virtax_program::serve_tcp(
            Server::builder().add_service(virtax_cluster::proposer::nodes()),
            SocketAddr::new(own.listen, ports::NODES),
            stop.clone(),
        ),
        virtax_program::serve_tcp(
            Server::builder().add_service(replica),
            SocketAddr::new(own.listen, ports::REPLICA),
            stop,
        ),
    )?;
    Ok(())
}
