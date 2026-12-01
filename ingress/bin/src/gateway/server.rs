use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use russh::keys::PublicKey;
use russh::server::{Auth, ChannelOpenHandle, Msg, PublicKeyOffer, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, Disconnect};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;
use virtax_machine::{MachineId, Phase};

use super::forward;
use super::inside::{Backend, Init, Place};
use super::session;
use crate::state::{GatewayId, Learned, SshKeyId, View};

pub struct Connection {
    gateway: GatewayId,
    learned: Learned,
    backend: Backend,
    signed: Option<Signed>,
    forwards: HashMap<(String, u32), CancellationToken>,
    ends: CancellationToken,
}

#[derive(Debug, Clone)]
pub struct Signed {
    pub user: String,
    pub key: SshKeyId,
    pub machine: MachineId,
    pub init: Init,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resting {
    Stopped,
    Paused,
    Hibernated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    GatewayGone,
    PointsElsewhere,
    KeyTaken,
    MachineGone(MachineId),
    Machine(MachineId, Resting),
    NodeStopping,
}

impl fmt::Display for Ended {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GatewayGone => f.write_str("the gateway is gone"),
            Self::PointsElsewhere => f.write_str("the gateway points elsewhere now"),
            Self::KeyTaken => f.write_str("the key is no longer one of the gateway's keys"),
            Self::MachineGone(machine) => write!(f, "the machine {machine} is gone"),
            Self::Machine(machine, Resting::Stopped) => {
                write!(f, "the machine {machine} is stopped")
            }
            Self::Machine(machine, Resting::Paused) => write!(f, "the machine {machine} is paused"),
            Self::Machine(machine, Resting::Hibernated) => {
                write!(f, "the machine {machine} is hibernated")
            }
            Self::NodeStopping => f.write_str("the ingress node is stopping"),
        }
    }
}

impl Connection {
    pub fn new(gateway: GatewayId, learned: Learned, backend: Backend) -> Self {
        Self {
            gateway,
            learned,
            backend,
            signed: None,
            forwards: HashMap::new(),
            ends: CancellationToken::new(),
        }
    }

    fn may_sign_in(&self, user: &str, offered: &PublicKey) -> Option<(SshKeyId, MachineId)> {
        let view = self.learned.borrow();
        let gateway = view
            .gateways
            .iter()
            .find(|gateway| gateway.id == self.gateway)?;
        let machine = gateway.to.clone()?;
        let key = gateway.keys.iter().find(|key| {
            PublicKey::from_openssh(&key.key)
                .is_ok_and(|known| known.key_data() == offered.key_data())
                && key
                    .users
                    .as_ref()
                    .is_none_or(|users| users.iter().any(|allowed| allowed == user))
        })?;
        Some((key.id.clone(), machine))
    }

    fn signed(&self) -> Result<&Signed, russh::Error> {
        self.signed.as_ref().ok_or(russh::Error::NotAuthenticated)
    }
}

pub fn standing(view: &View, gateway: &GatewayId, signed: &Signed) -> Result<(), Ended> {
    let gateway = view
        .gateways
        .iter()
        .find(|known| &known.id == gateway)
        .ok_or(Ended::GatewayGone)?;
    if gateway.to.as_ref() != Some(&signed.machine) {
        return Err(Ended::PointsElsewhere);
    }
    if !gateway.keys.iter().any(|key| key.id == signed.key) {
        return Err(Ended::KeyTaken);
    }
    let machine = view
        .machine(&signed.machine)
        .ok_or_else(|| Ended::MachineGone(signed.machine.clone()))?;
    let resting = match machine.phase {
        Phase::Running => return Ok(()),
        Phase::Stopped => Resting::Stopped,
        Phase::Paused => Resting::Paused,
        Phase::Hibernated => Resting::Hibernated,
    };
    Err(Ended::Machine(signed.machine.clone(), resting))
}

pub async fn connection(
    config: Arc<russh::server::Config>,
    socket: TcpStream,
    handler: Connection,
    stop: CancellationToken,
) {
    let _active = crate::metered::Active::enter(crate::metered::Kind::Gateway);
    let ends = handler.ends.clone();
    let gateway = handler.gateway.clone();
    let running = match russh::server::run_stream(config, socket, handler).await {
        Ok(running) => running,
        Err(error) => {
            crate::metered::connected(crate::metered::Kind::Gateway, false);
            tracing::debug!(%gateway, %error, "the connection ended before it began");
            return;
        }
    };
    let handle = running.handle();
    let stopping = async {
        stop.cancelled().await;
        let _ = handle
            .disconnect(
                Disconnect::ByApplication,
                Ended::NodeStopping.to_string(),
                String::new(),
            )
            .await;
        std::future::pending::<()>().await;
    };
    let mut ok = true;
    tokio::select! {
        ended = running => if let Err(error) = ended {
            ok = false;
            tracing::debug!(%gateway, %error, "the connection ended");
        },
        () = stopping => {}
    }
    crate::metered::connected(crate::metered::Kind::Gateway, ok);
    ends.cancel();
}

async fn watch(
    gateway: GatewayId,
    signed: Signed,
    mut learned: Learned,
    handle: russh::server::Handle,
    ends: CancellationToken,
) {
    loop {
        tokio::select! {
            () = ends.cancelled() => return,
            changed = learned.changed() => if changed.is_err() {
                return;
            },
        }
        let standing = standing(&learned.borrow_and_update(), &gateway, &signed);
        if let Err(ended) = standing {
            tracing::info!(%gateway, user = signed.user, reason = %ended, "ending the connection");
            let _ = handle
                .disconnect(Disconnect::ByApplication, ended.to_string(), String::new())
                .await;
            return;
        }
    }
}

fn place(host: &str, port: u32) -> Option<Place> {
    let port = u16::try_from(port).ok()?;
    let address = match host {
        "localhost" => None,
        "" | "*" | "0.0.0.0" => Some("0.0.0.0".to_owned()),
        "::" => Some("::".to_owned()),
        other => Some(other.to_owned()),
    };
    Some(Place::Port { port, address })
}

impl russh::server::Handler for Connection {
    type Error = russh::Error;

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(match self.may_sign_in(user, offer.public_key) {
            Some(_) => Auth::Accept,
            None => Auth::reject(),
        })
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let Some((key, machine)) = self.may_sign_in(user, key.public_key) else {
            tracing::info!(gateway = %self.gateway, user, "sign-in refused");
            return Ok(Auth::reject());
        };
        tracing::info!(gateway = %self.gateway, user, %key, "signed in");
        self.signed = Some(Signed {
            user: user.to_owned(),
            key,
            init: self.backend.init(&machine),
            machine,
        });
        Ok(Auth::Accept)
    }

    async fn auth_succeeded(&mut self, session: &mut Session) -> Result<(), Self::Error> {
        let signed = self.signed()?.clone();
        let standing = standing(&self.learned.borrow(), &self.gateway, &signed);
        if let Err(ended) = standing {
            tracing::info!(gateway = %self.gateway, user = signed.user, reason = %ended, "turned away");
            session.disconnect(Disconnect::ByApplication, &ended.to_string(), "")?;
            return Ok(());
        }
        tokio::spawn(watch(
            self.gateway.clone(),
            signed,
            self.learned.clone(),
            session.handle(),
            self.ends.clone(),
        ));
        Ok(())
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let signed = self.signed()?.clone();
        reply.accept().await;
        tokio::spawn(session::run(channel, signed, session.handle()));
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let init = self.signed()?.init.clone();
        let Some(to) = place(host_to_connect, port_to_connect) else {
            reply.reject(russh::ChannelOpenFailure::ConnectFailed).await;
            return Ok(());
        };
        tokio::spawn(forward::tunnel(init, to, channel, reply));
        Ok(())
    }

    async fn channel_open_direct_streamlocal(
        &mut self,
        channel: Channel<Msg>,
        socket_path: &str,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let init = self.signed()?.init.clone();
        tokio::spawn(forward::tunnel(
            init,
            Place::Socket(socket_path.to_owned()),
            channel,
            reply,
        ));
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    async fn env_request(
        &mut self,
        channel: ChannelId,
        _variable_name: &str,
        _variable_value: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        _data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        match session::Subsystem::parse(name) {
            Some(_) => session.channel_success(channel),
            None => session.channel_failure(channel),
        }
    }

    async fn agent_request(
        &mut self,
        _channel: ChannelId,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }

    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        session: &mut Session,
    ) -> Result<bool, Self::Error> {
        let init = self.signed()?.init.clone();
        let Some(at) = place(address, *port).filter(|_| *port != 0) else {
            return Ok(false);
        };
        let arrivals = match init.listen(at).await {
            Ok(arrivals) => arrivals,
            Err(error) => {
                tracing::info!(gateway = %self.gateway, address, port, %error, "cannot forward");
                return Ok(false);
            }
        };
        let forwarding = self.ends.child_token();
        tokio::spawn(forward::back(
            init,
            arrivals,
            address.to_owned(),
            *port,
            session.handle(),
            forwarding.clone(),
        ));
        if let Some(before) = self
            .forwards
            .insert((address.to_owned(), *port), forwarding)
        {
            before.cancel();
        }
        Ok(true)
    }

    async fn cancel_tcpip_forward(
        &mut self,
        address: &str,
        port: u32,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        Ok(match self.forwards.remove(&(address.to_owned(), port)) {
            Some(forwarding) => {
                forwarding.cancel();
                true
            }
            None => false,
        })
    }
}
