mod forward;
pub mod inside;
pub mod scp;
mod server;
mod session;
pub mod sftp;

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use russh::keys::PrivateKey;
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use virtax_cluster::NodeName;

use crate::addresses;
use crate::state::{GatewayId, Learned, View};

pub use inside::Backend;

const BIND_AGAIN: Duration = Duration::from_secs(2);
const KEEPALIVE: Duration = Duration::from_secs(30);
const KEEPALIVE_MISSED: usize = 3;
/// What a client may send on a channel before the gateway grants it more:
/// russh grants more only once less than half is left, so a client has about
/// half of it in flight a round trip, and at russh's default of 2 MiB an upload
/// over 60 ms carried a third of what a download did. The window bounds no
/// memory: russh grants as bytes arrive, and what the machine has not taken
/// yet waits in the channel's queues, which stop the connection's reading
/// when full, whatever the window.
const WINDOW: u32 = 16 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Answered {
    gateway: GatewayId,
    host_key: String,
}

/// Two gateways the state puts on one address and port: one listener can
/// answer only one, so the first in the state is served and the other is not.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Shared {
    at: SocketAddr,
    served: GatewayId,
    unserved: GatewayId,
}

struct Here {
    answered: HashMap<SocketAddr, Answered>,
    shared: Vec<Shared>,
}

pub async fn serve(own: NodeName, mut learned: Learned, backend: Backend, stop: CancellationToken) {
    let mut serving: HashMap<SocketAddr, (Answered, CancellationToken)> = HashMap::new();
    let mut told = HashSet::new();
    loop {
        let Here {
            answered: wanted,
            shared,
        } = answered_here(&learned.borrow_and_update(), &own);
        for Shared {
            at,
            served,
            unserved,
        } in newly_shared(&mut told, shared)
        {
            tracing::warn!(%at, %served, %unserved, "two gateways are on one address and port; only the first is served");
        }
        serving.retain(|at, (answered, listening)| {
            let keep = wanted.get(at) == Some(answered);
            if !keep {
                listening.cancel();
            }
            keep
        });
        for (at, answered) in wanted {
            if serving.contains_key(&at) {
                continue;
            }
            let listening = stop.child_token();
            tokio::spawn(listen(
                at,
                answered.clone(),
                learned.clone(),
                backend.clone(),
                listening.clone(),
            ));
            serving.insert(at, (answered, listening));
        }
        tokio::select! {
            () = stop.cancelled() => return,
            changed = learned.changed() => if changed.is_err() {
                return;
            },
        }
    }
}

fn answered_here(view: &View, own: &NodeName) -> Here {
    let held: Vec<IpAddr> = view.held_by(own).map(|(address, _)| address).collect();
    let mut answered = HashMap::new();
    let mut shared = Vec::new();
    for gateway in view
        .gateways
        .iter()
        .filter(|gateway| held.contains(&gateway.address))
    {
        let at = SocketAddr::new(gateway.address, gateway.port);
        match answered.entry(at) {
            Entry::Occupied(first) => {
                let first: &Answered = first.get();
                shared.push(Shared {
                    at,
                    served: first.gateway.clone(),
                    unserved: gateway.id.clone(),
                });
            }
            Entry::Vacant(free) => {
                free.insert(Answered {
                    gateway: gateway.id.clone(),
                    host_key: gateway.host_key.clone(),
                });
            }
        }
    }
    Here { answered, shared }
}

/// The pairs in `shared` not told of yet. A pair that is gone is forgotten,
/// so it is told of again if it comes back.
fn newly_shared(told: &mut HashSet<Shared>, shared: Vec<Shared>) -> Vec<Shared> {
    told.retain(|pair| shared.contains(pair));
    shared
        .into_iter()
        .filter(|pair| told.insert(pair.clone()))
        .collect()
}

fn config(host_key: &str) -> Result<Arc<russh::server::Config>, russh::keys::Error> {
    let key = PrivateKey::from_openssh(host_key)?;
    Ok(Arc::new(russh::server::Config {
        server_id: russh::SshId::Standard("SSH-2.0-virtax".into()),
        methods: russh::MethodSet::from(&[russh::MethodKind::PublicKey][..]),
        keys: vec![key],
        inactivity_timeout: None,
        keepalive_interval: Some(KEEPALIVE),
        keepalive_max: KEEPALIVE_MISSED,
        nodelay: true,
        window_size: WINDOW,
        ..Default::default()
    }))
}

/// A connection as a gateway takes it: sent on at once when its
/// configuration says so, as russh does only for the sockets it accepts
/// itself; otherwise each turn of a session waits on the client's delayed
/// acknowledgement.
async fn accept(
    listener: &TcpListener,
    config: &russh::server::Config,
) -> std::io::Result<(TcpStream, SocketAddr)> {
    let (socket, peer) = listener.accept().await?;
    if let Err(error) = socket.set_nodelay(config.nodelay) {
        tracing::warn!(%peer, %error, "a connection cannot be told to send at once");
    }
    Ok((socket, peer))
}

async fn listen(
    at: SocketAddr,
    answered: Answered,
    learned: Learned,
    backend: Backend,
    stop: CancellationToken,
) {
    let config = match config(&answered.host_key) {
        Ok(config) => config,
        Err(error) => {
            tracing::error!(gateway = %answered.gateway, %error, "the gateway's host key cannot be read");
            return;
        }
    };
    let listener = loop {
        match TcpListener::bind(at).await {
            Ok(listener) => break listener,
            Err(error) => {
                tracing::warn!(gateway = %answered.gateway, %at, %error, "cannot listen yet");
            }
        }
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(BIND_AGAIN) => {}
        }
    };
    tracing::info!(gateway = %answered.gateway, %at, "speaking SSH");
    loop {
        let accepted = tokio::select! {
            () = stop.cancelled() => return,
            accepted = accept(&listener, &config) => accepted,
        };
        let (socket, peer) = match accepted {
            Ok(accepted) => accepted,
            Err(error) => {
                tracing::warn!(gateway = %answered.gateway, %error, "accepting failed");
                continue;
            }
        };
        let allowed = learned
            .borrow()
            .gateways
            .iter()
            .find(|gateway| gateway.id == answered.gateway)
            .is_some_and(|gateway| addresses::allowed(gateway.from.as_deref(), peer.ip()));
        if !allowed {
            tracing::debug!(gateway = %answered.gateway, %peer, "not answered");
            drop(socket);
            continue;
        }
        tokio::spawn(server::connection(
            Arc::clone(&config),
            socket,
            server::Connection::new(
                answered.gateway.clone(),
                peer.ip(),
                learned.clone(),
                backend.clone(),
            ),
            stop.clone(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: &str = r#"
        [[ranges]]
        name = "gateways"
        use = "hosts"
        blocks = ["198.51.100.0/30"]
        held = [{ address = "198.51.100.1", by = "ingress-0" }]

        [[gateways]]
        id = "a"
        address = "198.51.100.1"
        port = 2222
        host-key = "a's key"

        [[gateways]]
        id = "b"
        address = "198.51.100.1"
        port = 2222
        host-key = "b's key"

        [[gateways]]
        id = "c"
        address = "198.51.100.1"
        port = 2223
        host-key = "c's key"
    "#;

    fn here() -> Here {
        let view: View = toml::from_str(VIEW).unwrap();
        let own: NodeName = toml::Value::String("ingress-0".to_owned())
            .try_into()
            .unwrap();
        answered_here(&view, &own)
    }

    fn at(port: u16) -> SocketAddr {
        SocketAddr::new("198.51.100.1".parse().unwrap(), port)
    }

    #[test]
    fn the_first_of_two_gateways_on_one_port_is_served_and_the_pair_named() {
        let here = here();
        assert_eq!(here.answered.len(), 2);
        assert_eq!(here.answered[&at(2222)].gateway, GatewayId::from("a"));
        assert_eq!(here.answered[&at(2223)].gateway, GatewayId::from("c"));
        assert_eq!(
            here.shared,
            vec![Shared {
                at: at(2222),
                served: GatewayId::from("a"),
                unserved: GatewayId::from("b"),
            }]
        );
    }

    /// A connection a gateway takes is sent on at once, as its
    /// configuration says.
    #[tokio::test]
    async fn a_connection_taken_is_sent_on_at_once() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let config = russh::server::Config {
            nodelay: true,
            ..Default::default()
        };
        let (client, taken) = tokio::join!(TcpStream::connect(at), accept(&listener, &config));
        let _client = client.unwrap();
        let (socket, _) = taken.unwrap();
        assert!(socket.nodelay().unwrap(), "TCP_NODELAY is set");
    }

    #[test]
    fn a_shared_port_is_told_once_while_it_lasts_and_again_if_it_comes_back() {
        let mut told = HashSet::new();
        let shared = here().shared;
        assert_eq!(newly_shared(&mut told, shared.clone()), shared);
        assert_eq!(newly_shared(&mut told, shared.clone()), vec![]);
        assert_eq!(newly_shared(&mut told, vec![]), vec![]);
        assert_eq!(newly_shared(&mut told, shared.clone()), shared);
    }
}
