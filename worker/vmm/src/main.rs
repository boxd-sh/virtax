use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use tonic::transport::{Channel, Server};
use virtax_storage::storage_client::StorageClient;
use virtax_vmm::orders::Orders;
use virtax_vmm::vmm_server::VmmServer;

#[derive(Parser)]
struct Flags {
    #[arg(long)]
    orders: PathBuf,
    #[arg(long, default_value = virtax_storage::BLOCKS)]
    blocks: PathBuf,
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

#[expect(dead_code, reason = "blocks from the storage server are not built")]
struct Storage(StorageClient<Channel>);

async fn run(flags: Flags) -> anyhow::Result<()> {
    let _storage = Storage(StorageClient::new(virtax_program::unix_channel(
        flags.blocks,
    )));
    let stop = virtax_program::stop_on_signals()?;
    virtax_program::serve_unix(
        Server::builder().add_service(VmmServer::new(Orders::new())),
        &flags.orders,
        stop,
    )
    .await?;
    Ok(())
}
