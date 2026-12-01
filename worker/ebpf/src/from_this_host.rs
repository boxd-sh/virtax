use aya_ebpf::programs::TcContext;
use virtax_network_maps::{Config, wrapped};

use crate::decision::{Decision, Reason};
use crate::packet::{Frame, IPV4, same};
use crate::{deliver, maps};

pub fn from_this_host(ctx: &TcContext, config: &Config) -> i32 {
    decide(ctx, config).conclude(ctx, config)
}

fn decide(ctx: &TcContext, config: &Config) -> Decision {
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
    match maps::net(destination) {
        Some(net) => deliver::to_net(frame, config, &net, destination, wrapped::NORMAL),
        None => Decision::Drop(Reason::NoRoute),
    }
}
