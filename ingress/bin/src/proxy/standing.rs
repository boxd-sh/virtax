//! What a host is, is asked of every connection to it for as long as the
//! connection lasts: each change to the node's view is looked at once it is
//! learned, never at a pace of the connection's own.

use std::mem::Discriminant;
use std::net::IpAddr;

use crate::addresses;
use crate::state::{DnsName, Host, HostId, HostTarget, Learned, Mode, Served, View};

#[derive(Debug, thiserror::Error)]
pub enum Lost {
    #[error("no host serves {0} as the connection's did")]
    Removed(DnsName),
    #[error("{caller} may no longer connect to {name}")]
    NotFrom { caller: IpAddr, name: DnsName },
    #[error("the host for {0} points elsewhere")]
    Elsewhere(DnsName),
}

/// What a connection holds to: its host, as long as the host serves its name
/// and lets its caller in; and, for bytes passed through, the machine they
/// go to as well.
#[derive(Debug, Clone)]
pub enum Holds {
    Host,
    Target(Option<HostTarget>),
}

#[derive(Clone)]
pub struct Standing {
    learned: Learned,
    name: DnsName,
    caller: IpAddr,
    host: HostId,
    mode: Discriminant<Mode>,
}

impl Standing {
    pub fn new(learned: Learned, name: DnsName, caller: IpAddr, host: &Host) -> Self {
        Self {
            learned,
            name,
            caller: caller.to_canonical(),
            host: host.id.clone(),
            mode: std::mem::discriminant(&host.mode),
        }
    }

    /// The connection's host as the node's view has it now.
    pub fn now(&self) -> Result<Host, Lost> {
        self.of(&self.learned.borrow()).cloned()
    }

    fn of<'a>(&self, view: &'a View) -> Result<&'a Host, Lost> {
        let host = match view.served_for(&self.name) {
            Some(Served::Host(host))
                if host.id == self.host && std::mem::discriminant(&host.mode) == self.mode =>
            {
                host
            }
            Some(Served::Host(_) | Served::Own(_)) | None => {
                return Err(Lost::Removed(self.name.clone()));
            }
        };
        match addresses::allowed(host.from.as_deref(), self.caller) {
            true => Ok(host),
            false => Err(Lost::NotFrom {
                caller: self.caller,
                name: self.name.clone(),
            }),
        }
    }

    /// Comes once the connection holds no longer: at once, if the view
    /// already says so. A node that stops following the cluster leaves its
    /// connections as they are.
    pub async fn lost(&self, holds: Holds) -> Lost {
        let mut learned = self.learned.clone();
        loop {
            {
                let view = learned.borrow_and_update();
                match (self.of(&view), &holds) {
                    (Err(lost), _) => return lost,
                    (Ok(host), Holds::Target(to)) if host.to != *to => {
                        return Lost::Elsewhere(self.name.clone());
                    }
                    (Ok(_), Holds::Host | Holds::Target(_)) => {}
                }
            }
            if learned.changed().await.is_err() {
                return std::future::pending().await;
            }
        }
    }
}
