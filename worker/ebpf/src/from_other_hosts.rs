use aya_ebpf::programs::TcContext;
use virtax_network_maps::{Config, Net, wrapped};

use crate::decision::{Decision, Reason};
use crate::packet::{self, Frame, IPV4, same};
use crate::wrap::{self, Wrapping};
use crate::{deliver, maps};

pub fn from_other_hosts(ctx: &TcContext, config: &Config) -> i32 {
    let traced = packet::fields(ctx).traced;
    decide(ctx, config, traced).conclude(ctx, config)
}

fn decide(ctx: &TcContext, config: &Config, traced: [u32; 2]) -> Decision {
    let Some(wrapping) = wrap::unwrapped(ctx, config, traced) else {
        return Decision::Drop(Reason::NotWrapped);
    };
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
    match admitted(&net, maps::net(packet.ip.source), &wrapping) {
        Ok(()) => deliver::to_net(frame, config, &net, destination, wrapped::NORMAL),
        Err(reason) => Decision::Drop(reason),
    }
}

fn admitted(receiver: &Net, sender: Option<Net>, wrapping: &Wrapping) -> Result<(), Reason> {
    match sender {
        Some(sender) if sender.network == receiver.network => Ok(()),
        Some(_) => Err(Reason::OtherNetwork),
        None if maps::is_underlay(wrapping.source) => Ok(()),
        None => Err(Reason::UnknownSource),
    }
}
