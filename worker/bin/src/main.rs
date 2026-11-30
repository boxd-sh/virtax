mod packets;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use tonic::transport::{Channel, Server};
use virtax_cluster::{Cluster, Configuration, Learner, Node, NodeAddress, REPLICA_PORT, Worker};
use virtax_storage::storage_link_client::StorageLinkClient;
use virtax_vmm::vmm_client::VmmClient;

#[expect(
    clippy::match_single_binding,
    reason = "the generated server of a service with no operations yet"
)]
mod proto {
    tonic::include_proto!("virtax.worker");
}

use proto::workers_client::WorkersClient;
use proto::workers_server::{self, WorkersServer};

const PEERS_PORT: u16 = 7403;
const VMMS: &str = "/run/virtax/vmm";

#[derive(Parser)]
#[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
struct Flags {
    #[command(subcommand)]
    started: Option<Started>,
    #[command(flatten)]
    node: NodeFlags,
}

#[derive(Subcommand)]
enum Started {
    Storage(StorageFlags),
}

#[derive(Args)]
struct NodeFlags {
    #[arg(long, required = true)]
    config: Option<PathBuf>,
    #[arg(long, default_value = virtax_storage::LINK)]
    link: PathBuf,
    #[arg(long, default_value = VMMS)]
    vmms: PathBuf,
}

#[derive(Args)]
struct StorageFlags {
    #[arg(long, default_value = virtax_storage::BLOCKS)]
    blocks: PathBuf,
    #[arg(long, default_value = virtax_storage::LINK)]
    link: PathBuf,
}

enum Role {
    Node {
        config: PathBuf,
        link: PathBuf,
        vmms: PathBuf,
    },
    Storage(StorageFlags),
}

impl From<Flags> for Role {
    fn from(flags: Flags) -> Self {
        match (flags.started, flags.node) {
            (Some(Started::Storage(storage)), _) => Self::Storage(storage),
            (
                None,
                NodeFlags {
                    config: Some(config),
                    link,
                    vmms,
                },
            ) => Self::Node { config, link, vmms },
            (None, NodeFlags { config: None, .. }) => {
                unreachable!("clap requires --config without a subcommand")
            }
        }
    }
}

struct Peers;

impl workers_server::Workers for Peers {}

#[expect(dead_code, reason = "the worker's work is not built yet")]
struct Held {
    cluster: Cluster,
    storage: StorageLinkClient<Channel>,
    vmms: PathBuf,
}

#[expect(dead_code, reason = "the worker's work is not built yet")]
impl Held {
    fn vmm(&self, socket: &str) -> VmmClient<Channel> {
        VmmClient::new(virtax_program::unix_channel(self.vmms.join(socket)))
    }

    fn peer(at: &NodeAddress) -> Result<WorkersClient<Channel>, virtax_program::Error> {
        virtax_program::tcp_channel(at.as_str(), PEERS_PORT).map(WorkersClient::new)
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    virtax_program::logs();
    tracing::debug!(go = %virtax_images::go_version(), "image converter linked in");
    match run(Flags::parse().into()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(role: Role) -> anyhow::Result<()> {
    let stop = virtax_program::stop_on_signals()?;
    match role {
        Role::Storage(flags) => {
            let sockets = virtax_storage::Sockets {
                blocks: flags.blocks,
                link: flags.link,
            };
            virtax_storage::serve(&sockets, stop).await?;
        }
        Role::Node { config, link, vmms } => {
            let Configuration { common, own } = Configuration::load(&config)?;
            let node = Node::Learner(Learner::Worker(Worker {
                name: own.name,
                at: own.at,
            }));
            let cluster = Cluster::new(node, common)?;
            let replica = cluster.replica();
            let _held = Held {
                cluster,
                storage: StorageLinkClient::new(virtax_program::unix_channel(link)),
                vmms,
            };
            tokio::try_join!(
                virtax_program::serve_tcp(
                    Server::builder().add_service(replica),
                    SocketAddr::new(own.listen, REPLICA_PORT),
                    stop.clone(),
                ),
                virtax_program::serve_tcp(
                    Server::builder().add_service(WorkersServer::new(Peers)),
                    SocketAddr::new(own.listen, PEERS_PORT),
                    stop,
                ),
            )?;
        }
    }
    Ok(())
}
