use std::net::SocketAddr;

use russh::server::{ChannelOpenHandle, Handle, Msg};
use russh::{Channel, ChannelOpenFailure};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::inside::{Arrived, Connection, Init, Place};

pub async fn bridge(channel: Channel<Msg>, mut inside: Connection) {
    let mut outside = channel.into_stream();
    if let Err(error) = tokio::io::copy_bidirectional(&mut outside, &mut inside).await {
        tracing::debug!(%error, "a forwarded connection broke");
    }
}

pub async fn tunnel(init: Init, to: Place, channel: Channel<Msg>, reply: ChannelOpenHandle) {
    match init.tunnel(to).await {
        Ok(inside) => {
            reply.accept().await;
            bridge(channel, inside).await;
        }
        Err(error) => {
            tracing::debug!(%error, "no tunnel");
            reply.reject(ChannelOpenFailure::ConnectFailed).await;
        }
    }
}

fn originator(arrived: &Arrived) -> (String, u32) {
    arrived
        .from
        .as_deref()
        .and_then(|from| from.parse::<SocketAddr>().ok())
        .map_or_else(
            || ("127.0.0.1".to_owned(), 0),
            |from| (from.ip().to_string(), u32::from(from.port())),
        )
}

pub async fn back(
    init: Init,
    mut arrivals: mpsc::Receiver<Arrived>,
    address: String,
    port: u32,
    handle: Handle,
    forwarding: CancellationToken,
) {
    loop {
        let arrived = tokio::select! {
            () = forwarding.cancelled() => return,
            arrived = arrivals.recv() => arrived,
        };
        let Some(arrived) = arrived else {
            return;
        };
        let (from, from_port) = originator(&arrived);
        let init = init.clone();
        let handle = handle.clone();
        let address = address.clone();
        tokio::spawn(async move {
            let inside = match init.accept(arrived.connection).await {
                Ok(inside) => inside,
                Err(error) => {
                    tracing::debug!(%error, "a forwarded connection was lost");
                    return;
                }
            };
            match handle
                .channel_open_forwarded_tcpip(address, port, from, from_port)
                .await
            {
                Ok(channel) => bridge(channel, inside).await,
                Err(error) => tracing::debug!(%error, "the client took no forwarded connection"),
            }
        });
    }
}

pub async fn agent(
    init: Init,
    mut arrivals: mpsc::Receiver<Arrived>,
    handle: Handle,
    ends: CancellationToken,
) {
    loop {
        let arrived = tokio::select! {
            () = ends.cancelled() => return,
            arrived = arrivals.recv() => arrived,
        };
        let Some(arrived) = arrived else {
            return;
        };
        let init = init.clone();
        let handle = handle.clone();
        tokio::spawn(async move {
            let inside = match init.accept(arrived.connection).await {
                Ok(inside) => inside,
                Err(error) => {
                    tracing::debug!(%error, "an agent connection was lost");
                    return;
                }
            };
            match handle.channel_open_agent().await {
                Ok(channel) => bridge(channel, inside).await,
                Err(error) => tracing::debug!(%error, "the client took no agent connection"),
            }
        });
    }
}
