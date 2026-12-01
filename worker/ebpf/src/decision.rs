use aya_ebpf::bindings::{TC_ACT_OK, TC_ACT_SHOT};
use aya_ebpf::helpers::bpf_redirect;
use aya_ebpf::programs::TcContext;
use virtax_network_maps::{Address, Config, Trace, reason};

use crate::{maps, wrap};

const PACKET_HOST: u32 = 0;

#[derive(Clone, Copy)]
#[repr(u32)]
pub enum Reason {
    Short = reason::SHORT,
    NotIpv4 = reason::NOT_IPV4,
    NoTap = reason::NO_TAP,
    Spoofed = reason::SPOOFED,
    Arp = reason::ARP,
    OtherNetwork = reason::OTHER_NETWORK,
    UnknownSource = reason::UNKNOWN_SOURCE,
    SentOnTwice = reason::SENT_ON_TWICE,
    Egress = reason::EGRESS,
    NoRoute = reason::NO_ROUTE,
    NotWrapped = reason::NOT_WRAPPED,
}

pub enum Decision {
    Host,
    Drop(Reason),
    Redirect { ifindex: u32 },
    Wrap { remote: Address, wrapped: u32 },
}

impl Decision {
    pub fn conclude(self, ctx: &TcContext, config: &Config) -> i32 {
        let (action, trace) = match self {
            Self::Host => {
                let _ = ctx.change_type(PACKET_HOST);
                (TC_ACT_OK, Trace::default())
            }
            Self::Drop(reason) => (
                TC_ACT_SHOT,
                Trace {
                    reason: reason as u32,
                    ..Trace::default()
                },
            ),
            Self::Redirect { ifindex } => (
                redirect(ifindex),
                Trace {
                    ifindex,
                    ..Trace::default()
                },
            ),
            Self::Wrap { remote, wrapped } => match wrap::wrap(ctx, remote, wrapped) {
                Ok(()) => (
                    redirect(config.tunnel),
                    Trace {
                        ifindex: config.tunnel,
                        remote,
                        wrapped,
                        ..Trace::default()
                    },
                ),
                Err(()) => (
                    TC_ACT_SHOT,
                    Trace {
                        reason: reason::WRAPPING,
                        ..Trace::default()
                    },
                ),
            },
        };
        maps::trace(
            config,
            Trace {
                action: action as u32,
                ..trace
            },
        );
        action
    }
}

fn redirect(ifindex: u32) -> i32 {
    // SAFETY: bpf_redirect only records where the packet goes once the program returns.
    unsafe { bpf_redirect(ifindex, 0) as i32 }
}
