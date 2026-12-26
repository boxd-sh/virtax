//! What a host is, is asked of every connection to it for as long as the
//! connection lasts: each change to the node's view is looked at once it is
//! learned, never at a pace of the connection's own.

use std::mem::Discriminant;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use crate::addresses;
use crate::state::{
    DnsName, Host, HostId, HostTarget, Learned, Mode, Program, Served, ServedAt, View,
};

#[derive(Debug, Clone, thiserror::Error)]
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

/// The connection's host in the view it was last looked up in.
pub struct Current {
    view: Arc<View>,
    at: usize,
}

impl Current {
    pub fn host(&self) -> &Host {
        &self.view.hosts[self.at]
    }

    pub fn view(&self) -> &View {
        &self.view
    }
}

/// The view a connection last looked its host up in, and what it found: a
/// request looks again only when the node has learned a newer view.
struct Seen {
    learned: Learned,
    view: Arc<View>,
    found: Result<usize, Lost>,
}

pub struct Standing {
    asked: Asked,
    seen: Mutex<Seen>,
}

#[derive(Clone)]
struct Asked {
    learned: Learned,
    name: DnsName,
    caller: IpAddr,
    host: HostId,
    mode: Discriminant<Mode>,
}

impl Clone for Standing {
    fn clone(&self) -> Self {
        let seen = self.seen();
        let seen = Seen {
            learned: seen.learned.clone(),
            view: Arc::clone(&seen.view),
            found: seen.found.clone(),
        };
        Self {
            asked: self.asked.clone(),
            seen: Mutex::new(seen),
        }
    }
}

impl Standing {
    pub fn new(learned: Learned, name: DnsName, caller: IpAddr, host: &Host) -> Self {
        let asked = Asked {
            learned: learned.clone(),
            name,
            caller: caller.to_canonical(),
            host: host.id.clone(),
            mode: std::mem::discriminant(&host.mode),
        };
        let mut learned = learned;
        let view = Arc::clone(&learned.borrow_and_update());
        let found = asked.of(&view);
        Self {
            asked,
            seen: Mutex::new(Seen {
                learned,
                view,
                found,
            }),
        }
    }

    fn seen(&self) -> std::sync::MutexGuard<'_, Seen> {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The connection's host as the node's view has it now: looked up again
    /// only when the view has changed since it last was.
    pub fn now(&self) -> Result<Current, Lost> {
        let mut seen = self.seen();
        if seen.learned.has_changed().unwrap_or(false) {
            let view = Arc::clone(&seen.learned.borrow_and_update());
            seen.found = self.asked.of(&view);
            seen.view = view;
        }
        let at = seen.found.clone()?;
        Ok(Current {
            view: Arc::clone(&seen.view),
            at,
        })
    }

    /// Whether the connection still holds, as the view has it now.
    pub fn still(&self, holds: &Holds) -> Result<(), Lost> {
        let current = self.now()?;
        self.asked.target(current.host(), holds)
    }

    /// Comes once the connection holds no longer: at once, if the view
    /// already says so. A node that stops following the cluster leaves its
    /// connections as they are.
    pub async fn lost(&self, holds: Holds) -> Lost {
        let mut learned = self.asked.learned.clone();
        loop {
            {
                let view = learned.borrow_and_update();
                let held = self
                    .asked
                    .of(&view)
                    .and_then(|at| self.asked.target(&view.hosts[at], &holds));
                if let Err(lost) = held {
                    return lost;
                }
            }
            if learned.changed().await.is_err() {
                return std::future::pending().await;
            }
        }
    }
}

impl Asked {
    fn of(&self, view: &View) -> Result<usize, Lost> {
        let at = match view.served_at(&self.name) {
            Some(ServedAt::Host(at))
                if view.hosts[at].id == self.host
                    && std::mem::discriminant(&view.hosts[at].mode) == self.mode =>
            {
                at
            }
            Some(ServedAt::Host(_) | ServedAt::Own(_)) | None => {
                return Err(Lost::Removed(self.name.clone()));
            }
        };
        match addresses::allowed(view.hosts[at].from.as_deref(), self.caller) {
            true => Ok(at),
            false => Err(Lost::NotFrom {
                caller: self.caller,
                name: self.name.clone(),
            }),
        }
    }

    fn target(&self, host: &Host, holds: &Holds) -> Result<(), Lost> {
        match holds {
            Holds::Target(to) if host.to != *to => Err(Lost::Elsewhere(self.name.clone())),
            Holds::Target(_) | Holds::Host => Ok(()),
        }
    }
}

/// What a connection to one of the cluster's own names (its API or its
/// console) holds to, for as long as it lasts: the name, as long as it
/// serves the same program and its from lets the caller in, as a host's
/// connection holds to its host.
#[derive(Clone)]
pub struct OwnStanding {
    learned: Learned,
    name: DnsName,
    program: Program,
    caller: IpAddr,
}

impl OwnStanding {
    pub fn new(learned: Learned, name: DnsName, program: Program, caller: IpAddr) -> Self {
        Self {
            learned,
            name,
            program,
            caller: caller.to_canonical(),
        }
    }

    fn holds(&self, view: &View) -> Result<(), Lost> {
        match view.served_for(&self.name) {
            Some(Served::Own(own)) if own.program == self.program => {
                match addresses::allowed(own.from.as_deref(), self.caller) {
                    true => Ok(()),
                    false => Err(Lost::NotFrom {
                        caller: self.caller,
                        name: self.name.clone(),
                    }),
                }
            }
            Some(Served::Own(_) | Served::Host(_)) | None => Err(Lost::Removed(self.name.clone())),
        }
    }

    /// Comes once the connection holds no longer: at once, if the view
    /// already says so.
    pub async fn lost(&self) -> Lost {
        let mut learned = self.learned.clone();
        loop {
            let held = self.holds(&learned.borrow_and_update());
            if let Err(lost) = held {
                return lost;
            }
            if learned.changed().await.is_err() {
                return std::future::pending().await;
            }
        }
    }
}
