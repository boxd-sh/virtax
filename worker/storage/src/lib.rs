use std::path::PathBuf;

use tokio_util::sync::CancellationToken;
use tonic::transport::Server;

tonic::include_proto!("virtax.storage");

pub const BLOCKS: &str = "/run/virtax/storage/blocks.sock";
pub const LINK: &str = "/run/virtax/storage/link.sock";

pub struct Sockets {
    pub blocks: PathBuf,
    pub link: PathBuf,
}

struct Blocks;

impl storage_server::Storage for Blocks {}

struct Link;

impl storage_link_server::StorageLink for Link {}

pub async fn serve(
    sockets: &Sockets,
    stop: CancellationToken,
) -> Result<(), virtax_program::Error> {
    tokio::try_join!(
        virtax_program::serve_unix(
            Server::builder().add_service(storage_server::StorageServer::new(Blocks)),
            &sockets.blocks,
            stop.clone(),
        ),
        virtax_program::serve_unix(
            Server::builder().add_service(storage_link_server::StorageLinkServer::new(Link)),
            &sockets.link,
            stop,
        ),
    )?;
    Ok(())
}
