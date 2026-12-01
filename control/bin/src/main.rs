use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use tonic::transport::Server;
use tower::Layer;
use virtax_cluster::{Cluster, Configuration, Control, Node, ports};

use crate::api::Api;

mod access;
mod acme;
mod api;
mod certificate;
mod cluster;
mod delegation;
mod disk;
mod failure;
mod fs;
mod gate;
mod gateway;
mod health;
mod host;
mod inside;
mod issue;
mod issuer;
mod limits;
mod machine;
mod network;
mod operator;
mod own;
mod point;
mod port;
mod range;
mod reach;
mod secret;
mod services;
mod signing;
mod things;
mod zone;
use virtax_control_api::access::access_server::AccessServer;
use virtax_control_api::certificate::certificate_server::CertificateServer;
use virtax_control_api::cluster::cluster_server::ClusterServer;
use virtax_control_api::disk::disk_server::DiskServer;
use virtax_control_api::fs::fs_server::FsServer;
use virtax_control_api::gateway::gateway_server::GatewayServer;
use virtax_control_api::guest_service::guest_service_server::GuestServiceServer;
use virtax_control_api::host::host_server::HostServer;
use virtax_control_api::host_service::host_service_server::HostServiceServer;
use virtax_control_api::inside::inside_server::InsideServer;
use virtax_control_api::issuer::issuer_server::IssuerServer;
use virtax_control_api::machine::machine_server::MachineServer;
use virtax_control_api::network::network_server::NetworkServer;
use virtax_control_api::point::point_server::PointServer;
use virtax_control_api::port::port_server::PortServer;
use virtax_control_api::range::range_server::RangeServer;
use virtax_control_api::secret::secret_server::SecretServer;
use virtax_control_api::zone::zone_server::ZoneServer;

#[derive(Parser)]
struct Flags {
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(clap::Subcommand)]
enum Command {
    Key {
        #[arg(long)]
        name: Option<String>,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    virtax_program::logs();
    let flags = Flags::parse();
    let Some(config) = flags.config.clone() else {
        tracing::error!("--config names the node's configuration");
        return ExitCode::from(2);
    };
    let ran = match flags.command {
        Some(Command::Key { name }) => operator::key(&config, name).await,
        None => run(config).await,
    };
    match ran {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(config: PathBuf) -> anyhow::Result<()> {
    let Configuration { common, own } = Configuration::load(&config)?;
    let node = Node::Control(Control {
        name: own.name,
        at: own.at,
    });
    let cluster = Cluster::start(node, common, &own.keep.join("control")).await?;
    let replica = cluster.replica();
    let nodes = cluster.nodes();
    let _ = rustls::crypto::ring::default_provider().install_default();
    let api = Api::new(Arc::new(cluster));

    let gate = gate::Gate::new(api.clone());
    let stop = virtax_program::stop_on_signals()?;
    tokio::spawn(health::check(api.clone(), stop.clone()));
    tokio::spawn(issue::obtain(api.clone(), stop.clone()));
    tokio::spawn(delegation::watch(api.clone(), stop.clone()));
    tokio::spawn(own::keep(api.clone(), stop.clone()));
    tokio::try_join!(
        virtax_program::serve_tcp(
            Server::builder()
                .add_service(gate.layer(ClusterServer::new(api.clone())))
                .add_service(gate.layer(NetworkServer::new(api.clone())))
                .add_service(gate.layer(DiskServer::new(api.clone())))
                .add_service(gate.layer(MachineServer::new(api.clone())))
                .add_service(gate.layer(PointServer::new(api.clone())))
                .add_service(gate.layer(RangeServer::new(api.clone())))
                .add_service(gate.layer(PortServer::new(api.clone())))
                .add_service(gate.layer(GatewayServer::new(api.clone())))
                .add_service(gate.layer(HostServer::new(api.clone())))
                .add_service(gate.layer(ZoneServer::new(api.clone())))
                .add_service(gate.layer(IssuerServer::new(api.clone())))
                .add_service(gate.layer(CertificateServer::new(api.clone())))
                .add_service(gate.layer(SecretServer::new(api.clone())))
                .add_service(gate.layer(AccessServer::new(api.clone())))
                .add_service(gate.layer(HostServiceServer::new(api.clone())))
                .add_service(gate.layer(GuestServiceServer::new(api.clone())))
                .add_service(gate.layer(InsideServer::new(api.clone())))
                .add_service(gate.layer(FsServer::new(api))),
            SocketAddr::new(own.listen, virtax_control_api::PORT),
            stop.clone(),
        ),
        virtax_program::serve_tcp(
            Server::builder().add_service(nodes),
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
