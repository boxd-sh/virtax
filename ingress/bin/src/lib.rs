pub mod addresses;
pub mod configuration;
pub mod dns;
pub mod gateway;
pub mod proxy;
pub mod report;
pub mod state;

use std::net::SocketAddr;
use std::path::PathBuf;

use tonic::transport::Server;
use virtax_cluster::{Cluster, Ingress, Learner, Node, ports};

use crate::configuration::Configuration;
use crate::state::Source;

pub struct Flags {
    pub config: PathBuf,
    pub state: Option<PathBuf>,
    pub fake_init: Option<PathBuf>,
}

pub async fn run(flags: Flags) -> anyhow::Result<()> {
    let Configuration {
        cluster: virtax_cluster::Configuration { common, own },
        ingress,
        ..
    } = Configuration::load(&flags.config)?;
    let node = Node::Learner(Learner::Ingress(Ingress {
        name: own.name.clone(),
        at: own.at,
    }));
    let controls = common.controls.clone();
    let cluster = Cluster::new(node, common)?;

    let stop = virtax_program::stop_on_signals()?;
    let source = match flags.state {
        Some(path) => Source::File(path),
        None => Source::Cluster,
    };
    let learned = state::learn(source, stop.clone())?;
    match flags.fake_init {
        Some(root) => {
            tokio::spawn(gateway::serve(
                own.name.clone(),
                learned.clone(),
                gateway::Backend::fake(root),
                stop.clone(),
            ));
        }
        None => tracing::warn!("no SSH gateway is served: nothing reaches init inside machines yet"),
    }
    if let Some(listener) = ingress.dns.clone() {
        tokio::spawn(dns::serve(listener, learned.clone(), stop.clone()));
    }
    tokio::spawn(proxy::serve(own.name.clone(), learned, stop.clone()));
    tokio::spawn(report::report(
        own.name.clone(),
        ingress,
        controls,
        stop.clone(),
    ));

    virtax_program::serve_tcp(
        Server::builder().add_service(cluster.replica()),
        SocketAddr::new(own.listen, ports::REPLICA),
        stop,
    )
    .await?;
    Ok(())
}
