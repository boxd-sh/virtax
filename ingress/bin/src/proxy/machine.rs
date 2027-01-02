use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::{TcpStream, ToSocketAddrs};
use virtax_machine::{MachineId, Phase};

use super::preface::{Ends, proxy_header};
use crate::state::{HostTarget, View};

pub const PATIENCE: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum Unreachable {
    #[error("the host points at nothing: its machine was removed")]
    Nothing,
    #[error("machine {0} is not in the state")]
    Unknown(MachineId),
    #[error("machine {machine} is {phase:?}")]
    NotRunning { machine: MachineId, phase: Phase },
    #[error("machine {0} has no address")]
    NoAddress(MachineId),
}

#[derive(Debug, thiserror::Error)]
pub enum Unanswered {
    #[error(transparent)]
    Unreachable(#[from] Unreachable),
    #[error("no answer within {0:?}")]
    TimedOut(Duration),
    #[error("the machine does not answer")]
    Refused(#[source] io::Error),
    #[error("the cluster has no control node")]
    NoControl,
}

/// Connects to `at`, from `from` when given and of the same family, within
/// `patience`. A `from` the host does not have, as a translated address, is
/// said and let go: the connection is made from whatever the host picks.
async fn connect(
    at: impl ToSocketAddrs,
    from: Option<std::net::IpAddr>,
    patience: Duration,
) -> Result<TcpStream, Unanswered> {
    let connected = async {
        let mut last = io::Error::new(io::ErrorKind::NotFound, "the address names nothing");
        for to in tokio::net::lookup_host(at)
            .await
            .map_err(Unanswered::Refused)?
        {
            let socket = match to {
                std::net::SocketAddr::V4(_) => tokio::net::TcpSocket::new_v4(),
                std::net::SocketAddr::V6(_) => tokio::net::TcpSocket::new_v6(),
            }
            .map_err(Unanswered::Refused)?;
            if let Some(from) = from.filter(|from| from.is_ipv4() == to.is_ipv4())
                && let Err(error) = socket.bind(std::net::SocketAddr::new(from, 0))
            {
                super::control::not_from_said(&from.to_string(), &error);
            }
            match socket.connect(to).await {
                Ok(stream) => return Ok(stream),
                Err(error) => last = error,
            }
        }
        Err(Unanswered::Refused(last))
    };
    tokio::time::timeout(patience, connected)
        .await
        .map_err(|_| Unanswered::TimedOut(patience))?
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preface {
    Nothing,
    Proxy(Ends),
}

impl Preface {
    pub fn of(proxy_protocol: bool, ends: Ends) -> Self {
        if proxy_protocol {
            Self::Proxy(ends)
        } else {
            Self::Nothing
        }
    }
}

pub fn reach(view: &View, to: Option<&HostTarget>) -> Result<SocketAddr, Unreachable> {
    let to = to.ok_or(Unreachable::Nothing)?;
    let machine = view
        .machine(&to.machine)
        .ok_or_else(|| Unreachable::Unknown(to.machine.clone()))?;
    match machine.phase {
        Phase::Running => {}
        phase @ (Phase::Stopped | Phase::Paused | Phase::Hibernated) => {
            return Err(Unreachable::NotRunning {
                machine: to.machine.clone(),
                phase,
            });
        }
    }
    let address = machine
        .address
        .ok_or_else(|| Unreachable::NoAddress(to.machine.clone()))?;
    Ok(SocketAddr::new(address, to.port))
}

pub async fn dial(at: impl ToSocketAddrs, preface: Preface) -> Result<TcpStream, Unanswered> {
    dial_within(at, preface, PATIENCE).await
}

pub async fn dial_within(
    at: impl ToSocketAddrs,
    preface: Preface,
    patience: Duration,
) -> Result<TcpStream, Unanswered> {
    dial_from_within(at, None, preface, patience).await
}

/// As [`dial_within`], from `from`.
pub async fn dial_from_within(
    at: impl ToSocketAddrs,
    from: Option<std::net::IpAddr>,
    preface: Preface,
    patience: Duration,
) -> Result<TcpStream, Unanswered> {
    dial_checked_from_within(at, from, preface, patience, || Ok(())).await
}

/// As [`dial`], `check` asked between the connect and its first byte: a
/// connection it refuses is closed empty, with no word of the caller, not
/// even the PROXY header.
pub async fn dial_checked(
    at: impl ToSocketAddrs,
    preface: Preface,
    check: impl FnOnce() -> Result<(), Unanswered>,
) -> Result<TcpStream, Unanswered> {
    dial_checked_from_within(at, None, preface, PATIENCE, check).await
}

async fn dial_checked_from_within(
    at: impl ToSocketAddrs,
    from: Option<std::net::IpAddr>,
    preface: Preface,
    patience: Duration,
    check: impl FnOnce() -> Result<(), Unanswered>,
) -> Result<TcpStream, Unanswered> {
    let mut stream = connect(at, from, patience).await?;
    #[cfg(test)]
    held::after_connect(&stream).await;
    check()?;
    stream.set_nodelay(true).map_err(Unanswered::Refused)?;
    if let Preface::Proxy(ends) = preface {
        stream
            .write_all(&proxy_header(ends))
            .await
            .map_err(Unanswered::Refused)?;
    }
    Ok(stream)
}

/// Dials `at` for the caller of `ends` as [`dial_within`] does, opening with
/// a header that names the caller with what `vouch` says of it and of this
/// connection's own ends, so that it holds for this connection alone.
pub async fn dial_vouched_within(
    at: impl ToSocketAddrs,
    from: Option<std::net::IpAddr>,
    ends: Ends,
    vouch: &virtax_cluster::proof::Vouch,
    patience: Duration,
) -> Result<TcpStream, Unanswered> {
    let mut stream = connect(at, from, patience).await?;
    stream.set_nodelay(true).map_err(Unanswered::Refused)?;
    let carried = virtax_cluster::proof::Vouched::Carried {
        caller: ends.caller,
        called: ends.local,
        from: stream.local_addr().map_err(Unanswered::Refused)?,
        to: stream.peer_addr().map_err(Unanswered::Refused)?,
    };
    let said = vouch.of(&carried, std::time::SystemTime::now());
    stream
        .write_all(&super::preface::vouched_header(ends, &said))
        .await
        .map_err(Unanswered::Refused)?;
    Ok(stream)
}

/// A dial held between its connect and its check, for a test to change what
/// the check reads meanwhile.
#[cfg(test)]
pub mod held {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use tokio::net::TcpStream;
    use tokio::sync::oneshot;

    type Held = (oneshot::Sender<()>, oneshot::Receiver<()>);

    static HELD: Mutex<Option<HashMap<u16, Held>>> = Mutex::new(None);

    /// The next dial to `port` is held once connected: the first end says
    /// it is, and sending on the second lets it go on to its check.
    pub fn at(port: u16) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (connected, is_connected) = oneshot::channel();
        let (go, gone_on) = oneshot::channel();
        HELD.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert_with(HashMap::new)
            .insert(port, (connected, gone_on));
        (is_connected, go)
    }

    pub(super) async fn after_connect(stream: &TcpStream) {
        let Ok(to) = stream.peer_addr() else {
            return;
        };
        let held = HELD
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
            .and_then(|held| held.remove(&to.port()));
        if let Some((connected, gone_on)) = held {
            let _ = connected.send(());
            let _ = gone_on.await;
        }
    }
}

#[cfg(test)]
mod checked_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use tokio::io::AsyncReadExt;

    use super::*;

    /// A change learned after a dial's connect but before its first byte
    /// closes the connection empty: the machine is sent no PROXY header, no
    /// word of the caller.
    #[tokio::test]
    async fn a_dial_refused_by_its_check_once_connected_sends_the_machine_nothing() {
        let machine = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a machine");
        let at = machine.local_addr().expect("its address");
        let heard = tokio::spawn(async move {
            let (mut stream, _) = machine.accept().await.expect("the dial's connection");
            let mut heard = Vec::new();
            let _ =
                tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut heard)).await;
            heard
        });
        let (connected, go) = held::at(at.port());
        let gone = Arc::new(AtomicBool::new(false));
        let went = Arc::clone(&gone);
        let ends = Ends {
            caller: "192.0.2.7:40000".parse().expect("the caller"),
            local: "192.0.2.1:443".parse().expect("the node's end"),
        };
        let dialed = tokio::spawn(async move {
            dial_checked(at, Preface::Proxy(ends), || {
                match went.load(Ordering::SeqCst) {
                    true => Err(Unanswered::Refused(io::Error::other("the host went"))),
                    false => Ok(()),
                }
            })
            .await
        });
        connected.await.expect("the dial is held once connected");
        gone.store(true, Ordering::SeqCst);
        go.send(()).expect("the dial goes on");
        let dialed = dialed.await.expect("its task");
        let heard = heard.await.expect("the machine listens");
        assert!(
            heard.is_empty(),
            "the machine was sent: {:?}",
            String::from_utf8_lossy(&heard)
        );
        assert!(dialed.is_err(), "the check refused it");
    }
}
