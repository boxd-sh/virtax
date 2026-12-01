use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use virtax_machine::{MachineId, Phase};

use super::preface::{Ends, proxy_header};
use crate::state::{HostTarget, View};

const PATIENCE: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum Unreachable {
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
    #[error("the machine did not answer within {PATIENCE:?}")]
    TimedOut,
    #[error("the machine does not answer")]
    Refused(#[source] io::Error),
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

pub fn reach(view: &View, to: &HostTarget) -> Result<SocketAddr, Unreachable> {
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

pub async fn dial(at: SocketAddr, preface: Preface) -> Result<TcpStream, Unanswered> {
    let mut stream = tokio::time::timeout(PATIENCE, TcpStream::connect(at))
        .await
        .map_err(|_| Unanswered::TimedOut)?
        .map_err(Unanswered::Refused)?;
    stream.set_nodelay(true).map_err(Unanswered::Refused)?;
    if let Preface::Proxy(ends) = preface {
        stream
            .write_all(&proxy_header(ends))
            .await
            .map_err(Unanswered::Refused)?;
    }
    Ok(stream)
}
