use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;

#[derive(Parser)]
struct Flags {
    #[arg(long)]
    config: PathBuf,
    #[arg(long)]
    state: Option<PathBuf>,
    #[arg(long)]
    fake_init: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> ExitCode {
    virtax_program::logs();
    let Flags {
        config,
        state,
        fake_init,
    } = Flags::parse();
    match virtax_ingress::run(virtax_ingress::Flags {
        config,
        state,
        fake_init,
    })
    .await
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}
