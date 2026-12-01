mod blocks;
pub mod config;
pub mod engine;
mod link;
pub mod memory;
mod orders;
mod pools;
mod vhost;
mod wire;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use tonic::transport::Server;

pub use blocks::socket_name as vhost_socket_name;
pub use config::Config;

tonic::include_proto!("virtax.storage");

pub const BLOCKS: &str = "/run/virtax/storage/blocks.sock";
pub const LINK: &str = "/run/virtax/storage/link.sock";

pub struct Sockets {
    pub blocks: PathBuf,
    pub link: PathBuf,
}

pub fn vhost_socket(blocks: &Path, volume: &virtax_machine::VolumeName) -> PathBuf {
    blocks::socket(&vhost_directory(blocks), volume)
}

fn vhost_directory(blocks: &Path) -> PathBuf {
    blocks
        .parent()
        .map_or_else(|| PathBuf::from("vhost"), |parent| parent.join("vhost"))
}

const LAST_PUSH: Duration = Duration::from_secs(60);

fn push_before_stopping(engine: &engine::Engine, link: &link::Link) {
    let started = Instant::now();
    while !engine.settle(Duration::from_secs(1)) {
        if started.elapsed() > LAST_PUSH || link.unanswerable() {
            tracing::warn!(left = ?engine.left_to_push(), "stopping with layers not yet in the pool; they are on this worker's disk and are pushed when their volume is warm here again");
            return;
        }
    }
    tracing::info!(took = ?started.elapsed(), "everything written is in the pool");
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Engine(#[from] engine::EngineError),
    #[error(transparent)]
    Pools(#[from] pools::PoolsError),
    #[error(transparent)]
    Serve(#[from] virtax_program::Error),
    #[error("cannot start looking at the room for writes: {0}")]
    Room(#[source] std::io::Error),
}

pub async fn serve(
    config: Config,
    module: Arc<dyn memory::Module>,
    sockets: &Sockets,
    stop: CancellationToken,
) -> Result<(), Error> {
    let link = link::Link::new();
    let engine = engine::Engine::new(engine::EngineConfig {
        node: engine::NodeName::from(config.node.as_str()),
        local: config.local.clone(),
        pools: pools::open(&config.pools)?,
        chunk: config.chunk,
        segment: engine::SEGMENT,
        cluster: link.clone(),
        pieces: engine::PIECES,
    })?;
    let watcher = vhost::Watcher::start(
        Arc::new(vhost::FileSystem(config.local.clone())),
        vhost::BUDGET,
    )
    .map_err(Error::Room)?;
    let blocks = Arc::new(blocks::Blocks::new(
        engine.clone(),
        watcher,
        vhost_directory(&sockets.blocks),
        config.queues.get(),
    ));
    let orders = orders::Orders::new(engine.clone(), link.clone(), module, blocks.clone());
    let ending = tokio::spawn({
        let link = link.clone();
        let stop = stop.clone();
        let blocks = blocks.clone();
        let engine = engine.clone();
        async move {
            stop.cancelled().await;
            let waiting = link.clone();
            let _ = tokio::task::spawn_blocking(move || {
                blocks.stop();
                engine.write_out();
                push_before_stopping(&engine, &waiting);
            })
            .await;
            link.stop();
        }
    });
    let served = tokio::try_join!(
        virtax_program::serve_unix(
            Server::builder().add_service(storage_server::StorageServer::from_arc(blocks.clone())),
            &sockets.blocks,
            stop.clone(),
        ),
        virtax_program::serve_unix(
            Server::builder().add_service(storage_link_server::StorageLinkServer::new(
                link::LinkService {
                    link: link.clone(),
                    orders,
                }
            )),
            &sockets.link,
            stop,
        ),
    );
    match &served {
        Ok(_) => {
            let _ = ending.await;
        }
        Err(_) => ending.abort(),
    }
    link.stop();
    let stopping = blocks.clone();
    let _ = tokio::task::spawn_blocking(move || {
        stopping.stop();
        engine.stop();
    })
    .await;
    served?;
    Ok(())
}
