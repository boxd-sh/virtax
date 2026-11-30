use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use tonic::transport::Server;
use virtax_cluster::{Cluster, Configuration, Ingress, Learner, Node, REPLICA_PORT};

#[derive(Parser)]
struct Flags {
    #[arg(long)]
    config: PathBuf,
}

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
    let node = Node::Learner(Learner::Ingress(Ingress {
        name: own.name,
        at: own.at,
    }));
    let cluster = Cluster::new(node, common)?;

    let stop = virtax_program::stop_on_signals()?;
    virtax_program::serve_tcp(
        Server::builder().add_service(cluster.replica()),
        SocketAddr::new(own.listen, REPLICA_PORT),
        stop,
    )
    .await?;
    Ok(())
}
