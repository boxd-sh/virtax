use clap::Args;
use clap_complete::engine::{ArgValueCompleter, CompletionCandidate};

use crate::Ran;
use crate::cx::Cx;

#[derive(Args)]
pub struct Completion {}

impl Completion {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Ok(0)
    }
}

pub fn complete() {}

#[derive(Clone, Copy, Debug)]
pub enum Thing {
    Machine,
    Disk,
    Point,
    Network,
    Port,
    Gateway,
    Host,
    Zone,
    Certificate,
    Store,
    Key,
    Node,
    Range,
    Issuer,
    HostService,
    GuestService,
}

fn offered(thing: Thing, typed: &str) -> Vec<CompletionCandidate> {
    let _ = (thing, typed);
    Vec::new()
}

pub fn thing(thing: Thing) -> ArgValueCompleter {
    ArgValueCompleter::new(move |typed: &std::ffi::OsStr| offered(thing, &typed.to_string_lossy()))
}

pub fn secret_word() -> ArgValueCompleter {
    ArgValueCompleter::new(|_: &std::ffi::OsStr| Vec::new())
}

pub fn port_target() -> ArgValueCompleter {
    ArgValueCompleter::new(|_: &std::ffi::OsStr| Vec::new())
}

pub fn host_target() -> ArgValueCompleter {
    ArgValueCompleter::new(|_: &std::ffi::OsStr| Vec::new())
}

pub fn block_device() -> ArgValueCompleter {
    ArgValueCompleter::new(|_: &std::ffi::OsStr| Vec::new())
}

pub fn net_device() -> ArgValueCompleter {
    ArgValueCompleter::new(|_: &std::ffi::OsStr| Vec::new())
}

pub fn device_name() -> ArgValueCompleter {
    ArgValueCompleter::new(|_: &std::ffi::OsStr| Vec::new())
}
