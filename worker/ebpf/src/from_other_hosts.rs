use aya_ebpf::programs::TcContext;
use virtax_network_maps::{Config, wrapped};

use crate::decision::{Decision, Reason};
use crate::packet::{self, Frame, IPV4, same};
use crate::wrap;
use crate::{deliver, maps};

pub fn from_other_hosts(ctx: &TcContext, config: &Config) -> i32 {
    let traced = packet::fields(ctx).traced;
    decide(ctx, config, traced).conclude(ctx, config)
}

fn decide(ctx: &TcContext, config: &Config, traced: [u32; 2]) -> Decision {
    let Some(wrapping) = wrap::unwrapped(ctx, config, traced) else {
        return Decision::Drop(Reason::NotWrapped);
    };
    if !maps::is_underlay(wrapping.source) {
        return Decision::Drop(Reason::UnknownSource);
    }
    let Some(frame) = Frame::headers(ctx) else {
        return Decision::Drop(Reason::Short);
    };
    let Some(ethernet) = frame.ethernet() else {
        return Decision::Drop(Reason::Short);
    };
    if !same(&ethernet.kind, &IPV4) {
        return Decision::Drop(Reason::NotIpv4);
    }
    let Some(packet) = frame.ipv4() else {
        return Decision::Drop(Reason::Short);
    };
    let destination = packet.ip.destination;
    let Some(net) = maps::net(destination) else {
        return if maps::is_this_host(destination) {
            Decision::Host
        } else {
            Decision::Drop(Reason::NoRoute)
        };
    };
    if deliver::here(&net).is_none() {
        return if wrapping.wrapped == wrapped::SENT_ON {
            Decision::Drop(Reason::SentOnTwice)
        } else {
            deliver::to_net(frame, config, &net, destination, wrapped::SENT_ON)
        };
    }
    match maps::net(packet.ip.source) {
        Some(sender) if sender.network != net.network => Decision::Drop(Reason::OtherNetwork),
        _ => deliver::to_net(frame, config, &net, destination, wrapped::NORMAL),
    }
}
