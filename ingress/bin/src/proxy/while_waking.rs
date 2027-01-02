//! What the tests of a host that goes while its machine wakes share: a view
//! with the host and its machine asleep, one without the host and the
//! machine running, and a machine that counts what it is dialed.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::Notify;

use super::wake::{Asked, Asker, Wakes};
use virtax_machine::{MachineId, Phase};

use crate::state::{DnsName, Host, HostId, HostName, HostTarget, Machine, Mode, View};

pub const CALLER: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7));

pub const NAME: &str = "app.example.test";

pub fn name() -> DnsName {
    NAME.parse().expect("a name")
}

/// A machine on this host that counts the connections it is dialed.
pub struct Counted {
    pub at: SocketAddr,
    dialed: Arc<AtomicUsize>,
}

impl Counted {
    pub async fn new() -> Self {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("a port for the machine");
        let at = listener.local_addr().expect("its address");
        let dialed = Arc::new(AtomicUsize::new(0));
        let counting = Arc::clone(&dialed);
        tokio::spawn(async move {
            while let Ok((_stream, _)) = listener.accept().await {
                counting.fetch_add(1, Ordering::SeqCst);
            }
        });
        Self { at, dialed }
    }

    /// The connections dialed so far, once the machine has taken what came.
    pub async fn dialed(&self) -> usize {
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        self.dialed.load(Ordering::SeqCst)
    }
}

pub fn host(mode: Mode, machine: &Counted) -> Host {
    Host {
        id: HostId::from("hst_one"),
        hostname: HostName::try_from(String::from(NAME)).expect("a host's name"),
        mode,
        to: Some(HostTarget {
            machine: MachineId::from("m"),
            port: machine.at.port(),
        }),
        from: None,
        proxy_protocol: false,
        wakes: true,
    }
}

/// The view with `hosts`, the host's machine in `phase`.
pub fn view(hosts: Vec<Host>, phase: Phase) -> Arc<View> {
    Arc::new(View {
        machines: vec![Machine {
            id: MachineId::from("m"),
            address: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            on: None,
            phase,
            wanted: None,
            waiting: None,
            nets: Vec::new(),
        }],
        hosts,
        ..Default::default()
    })
}

/// A cluster that takes every wake and says when one is asked.
pub struct Taking(pub Arc<Notify>);

impl Asker for Taking {
    fn wake(&self, _: &MachineId, _: &HostId) -> Asked {
        self.0.notify_one();
        Box::pin(async { Ok(()) })
    }
}

/// The node's wakes, and what says a wake was asked for.
pub fn wakes() -> (Wakes, Arc<Notify>) {
    let asked = Arc::new(Notify::new());
    (Wakes::new(Arc::new(Taking(Arc::clone(&asked)))), asked)
}
