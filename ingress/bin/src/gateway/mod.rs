mod forward;
pub mod inside;
pub mod scp;
mod server;
mod session;
pub mod sftp;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use russh::keys::PrivateKey;
use tokio::net::TcpListener;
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

pub async fn serve(own: NodeName, mut learned: Learned, backend: Backend, stop: CancellationToken) {
    let mut serving: HashMap<SocketAddr, (Answered, CancellationToken)> = HashMap::new();
    loop {
        let wanted = answered_here(&learned.borrow_and_update(), &own);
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

fn answered_here(view: &View, own: &NodeName) -> HashMap<SocketAddr, Answered> {
    let held: Vec<IpAddr> = view.held_by(own).map(|(address, _)| address).collect();
    view.gateways
        .iter()
        .filter(|gateway| held.contains(&gateway.address))
        .map(|gateway| {
            (
                SocketAddr::new(gateway.address, gateway.port),
                Answered {
                    gateway: gateway.id.clone(),
                    host_key: gateway.host_key.clone(),
                },
            )
        })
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
            accepted = listener.accept() => accepted,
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
            server::Connection::new(answered.gateway.clone(), learned.clone(), backend.clone()),
            stop.clone(),
        ));
    }
}
