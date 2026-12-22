use std::time::Duration;

use anyhow::{Context, bail};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use virtax_cluster::ports;

use crate::proto::reach_client::ReachClient;
use crate::proto::{Chunk, ConsoleRequest, ConsoleStart, console_request};

const DONE: &str = "virtax-worker-typed";

pub async fn typed(
    at: &str,
    proof: virtax_cluster::proof::Carry,
    machine: &str,
    command: &str,
    patience: Duration,
) -> anyhow::Result<Vec<String>> {
    let channel = virtax_program::node_channel(at, ports::WORKERS)?;
    let mut reach = ReachClient::with_interceptor(channel, proof);
    let (typing, typed) = mpsc::channel(4);
    let request = |request| ConsoleRequest {
        request: Some(request),
    };
    typing
        .send(request(console_request::Request::Start(ConsoleStart {
            machine: machine.to_owned(),
        })))
        .await?;
    let mut written = tokio::time::timeout(patience, reach.console(ReceiverStream::new(typed)))
        .await
        .with_context(|| format!("the worker does not open the machine's console in {patience:?}"))?
        .context("the worker does not open the machine's console")?
        .into_inner();
    typing
        .send(request(console_request::Request::Chunk(Chunk {
            bytes: format!("{command}; echo {DONE}-$((40+2))\n").into_bytes(),
        })))
        .await?;
    let mark = format!("{DONE}-42");
    let mut seen = String::new();
    let reading = async {
        while let Some(chunk) = written.message().await? {
            seen.push_str(&String::from_utf8_lossy(&chunk.bytes));
            if seen.contains(&mark) {
                return anyhow::Ok(());
            }
        }
        bail!("the console ended before the command was done")
    };
    let read = tokio::time::timeout(patience, reading).await;
    if !matches!(read, Ok(Ok(()))) {
        let tail: String = seen
            .chars()
            .rev()
            .take(600)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        tracing::warn!(%machine, seen = %tail.escape_debug(), "what the console wrote");
    }
    read.with_context(|| format!("{machine} did not finish {command:?} in {patience:?}"))??;
    let lines: Vec<String> = seen
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .skip_while(|line| !line.contains("$((40+2))"))
        .skip(1)
        .take_while(|line| !line.contains(&mark))
        .map(str::to_owned)
        .collect();
    drop(typing);
    Ok(lines)
}
