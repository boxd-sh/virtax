mod forward;
mod hello;
mod machine;
mod plain;
mod preface;
mod secure;

use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use nix::sys::socket::{setsockopt, sockopt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio_util::sync::CancellationToken;
use virtax_cluster::NodeName;

use crate::state::{Learned, RangeUse};

pub use preface::Ends;

const RETRY: Duration = Duration::from_secs(1);
const BACKLOG: u32 = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Port {
    Https,
    Http,
}

impl Port {
    const ALL: [Self; 2] = [Self::Https, Self::Http];

    fn number(self) -> u16 {
        match self {
            Self::Https => 443,
            Self::Http => 80,
        }
    }
}

pub async fn serve(own: NodeName, mut learned: Learned, stop: CancellationToken) {
    let mut held: HashMap<IpAddr, CancellationToken> = HashMap::new();
    loop {
        let wanted: HashSet<IpAddr> = learned
            .borrow_and_update()
            .held_by(&own)
            .filter(|(_, range_use)| matches!(range_use, RangeUse::Hosts))
            .map(|(address, _)| address)
            .collect();
        held.retain(|address, listening| {
            let keep = wanted.contains(address);
            if !keep {
                tracing::info!(%address, "no longer taking connections for hosts");
                listening.cancel();
            }
            keep
        });
        for address in wanted {
            held.entry(address).or_insert_with(|| {
                let listening = stop.child_token();
                for port in Port::ALL {
                    tokio::spawn(listen(
                        SocketAddr::new(address, port.number()),
                        port,
                        learned.clone(),
                        listening.clone(),
                    ));
                }
                listening
            });
        }
        tokio::select! {
            () = stop.cancelled() => return,
            changed = learned.changed() => {
                if changed.is_err() {
                    stop.cancelled().await;
                    return;
                }
            }
        }
    }
}

async fn listen(at: SocketAddr, port: Port, learned: Learned, stop: CancellationToken) {
    let listener = loop {
        match bind(at) {
            Ok(listener) => break listener,
            Err(error) => {
                tracing::warn!(%at, %error, "cannot listen yet");
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(RETRY) => {}
                }
            }
        }
    };
    tracing::info!(%at, "taking connections for hosts");
    loop {
        let accepted = tokio::select! {
            () = stop.cancelled() => return,
            accepted = listener.accept() => accepted,
        };
        match accepted {
            Ok((stream, caller)) => {
                tokio::spawn(handle(stream, caller, port, learned.clone()));
            }
            Err(error) => {
                tracing::warn!(%at, %error, "cannot take a connection");
                tokio::time::sleep(RETRY / 10).await;
            }
        }
    }
}

async fn handle(stream: TcpStream, caller: SocketAddr, port: Port, learned: Learned) {
    let local = match stream.local_addr() {
        Ok(local) => local,
        Err(error) => {
            tracing::debug!(%caller, %error, "the connection is gone");
            return;
        }
    };
    let ends = Ends { caller, local };
    match port {
        Port::Https => secure::connection(stream, ends, learned).await,
        Port::Http => plain::connection(stream, ends, learned).await,
    }
}

fn bind(at: SocketAddr) -> io::Result<TcpListener> {
    let socket = match at {
        SocketAddr::V4(_) => TcpSocket::new_v4()?,
        SocketAddr::V6(_) => TcpSocket::new_v6()?,
    };
    socket.set_reuseaddr(true)?;
    setsockopt(&socket, sockopt::IpFreebind, &true)?;
    socket.bind(at)?;
    socket.listen(BACKLOG)
}
