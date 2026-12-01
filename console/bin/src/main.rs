use std::net::SocketAddr;
use std::process::ExitCode;

use axum::Router;
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use clap::Parser;
use include_dir::{Dir, include_dir};

static PAGE: Dir<'_> = include_dir!("$OUT_DIR/page");

const INDEX: &str = "index.html";

#[derive(Parser)]
struct Flags {
    #[arg(long, default_value = "[::]:7480")]
    listen: SocketAddr,
    #[arg(long)]
    control: virtax_client::ApiName,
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
    let client = virtax_client::reach(&flags.control, None).await?;
    let console = Router::new().fallback(page).with_state(client);
    let stop = virtax_program::stop_on_signals()?;
    let listener = tokio::net::TcpListener::bind(flags.listen).await?;
    tracing::info!(at = %flags.listen, "listening");
    axum::serve(listener, console)
        .with_graceful_shutdown(stop.cancelled_owned())
        .await?;
    Ok(())
}

async fn page(uri: Uri) -> Response {
    let path = match uri.path().trim_start_matches('/') {
        "" => INDEX,
        path => path,
    };
    match PAGE.get_file(path) {
        Some(file) => {
            let kind = mime_guess::from_path(path).first_or_octet_stream();
            ([(header::CONTENT_TYPE, kind.as_ref())], file.contents()).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
