//! What the guest's program crate gives on Unix, for Windows, where vx and the installer run: the few parts of it that
//! are no Unix's, as it has them. The guest's crate is not built for Windows, and is not changed for it: its source is
//! part of the guest's files, which change only with what a machine runs.

use std::future::Future;
use std::io;
use std::time::Duration;

use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

pub const GRACE: Duration = Duration::from_secs(10);

pub fn logs() {
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_env_filter(
            EnvFilter::try_from_env("VIRTAX_LOG").unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
}

/// A token cancelled when the program is asked to stop: Ctrl-C, Ctrl-Break, or its console closing.
pub fn stop_on_signals() -> io::Result<CancellationToken> {
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    let mut broken = tokio::signal::windows::ctrl_break()?;
    let mut closed = tokio::signal::windows::ctrl_close()?;
    let stop = CancellationToken::new();
    let stopping = stop.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = broken.recv() => {}
            _ = closed.recv() => {}
        }
        tracing::info!("stopping");
        stopping.cancel();
    });
    Ok(stop)
}

/// Serves until `stop`, then gives the calls still open `grace` to end before it closes them.
pub async fn within_grace<T>(
    served: impl Future<Output = Result<(), T>>,
    stop: &CancellationToken,
    grace: Duration,
) -> Result<(), T> {
    let deadline = async {
        stop.cancelled().await;
        tokio::time::sleep(grace).await;
        tracing::warn!("connections still open after the grace period; closing them");
    };
    tokio::select! {
        served = served => served,
        () = deadline => Ok(()),
    }
}

/// The kernel's keepalive for a taken connection, best-effort, with the times the Unix side gives it: idle a minute,
/// then asked every ten seconds. Windows asks ten times before it lets go, where Linux is told six.
pub fn keep_alive(stream: &TcpStream, idle: Duration, interval: Duration) -> io::Result<()> {
    let kept = socket2::TcpKeepalive::new()
        .with_time(idle)
        .with_interval(interval);
    socket2::SockRef::from(stream).set_tcp_keepalive(&kept)
}
