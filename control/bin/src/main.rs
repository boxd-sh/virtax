use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use tonic::transport::{Channel, Server};
use virtax_cluster::proto::replica_client::ReplicaClient;
use virtax_cluster::{Cluster, Configuration, Control, NODES_PORT, Node, REPLICA_PORT};
use virtax_control_api::control_server::{self, ControlServer};

#[derive(Parser)]
struct Flags {
    #[arg(long)]
    config: PathBuf,
}

#[expect(dead_code, reason = "no operation of the control API is built yet")]
struct Api {
    cluster: Cluster,
    replicas: Vec<ReplicaClient<Channel>>,
}

impl control_server::Control for Api {}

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
            virtax_program::tcp_channel(control.at.as_str(), REPLICA_PORT).map(ReplicaClient::new)
        })
        .collect::<Result<_, _>>()?;
    let replica = cluster.replica();
    let api = ControlServer::new(Api { cluster, replicas });

    let stop = virtax_program::stop_on_signals()?;
    tokio::try_join!(
        virtax_program::serve_tcp(
            Server::builder().add_service(api),
            SocketAddr::new(own.listen, virtax_control_api::PORT),
            stop.clone(),
        ),
        virtax_program::serve_tcp(
            Server::builder().add_service(virtax_cluster::proposer::nodes()),
            SocketAddr::new(own.listen, NODES_PORT),
            stop.clone(),
        ),
        virtax_program::serve_tcp(
            Server::builder().add_service(replica),
            SocketAddr::new(own.listen, REPLICA_PORT),
            stop,
        ),
    )?;
    Ok(())
}
