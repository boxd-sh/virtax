use aya_ebpf::bindings::TC_ACT_REDIRECT;
use aya_ebpf::programs::TcContext;
use virtax_network_maps::{
    Address, Config, Hardware, PortKey, Trace, hardware, protocol, reason, wrapped,
};

use crate::decision::{Decision, Reason};
use crate::egress::{self, Leaving};
use crate::packet::{self, ARP, Frame, IPV4, Packet, same};
use crate::{arp, deliver, dhcp, maps};

const DHCP_CLIENT: [u8; 2] = 68u16.to_be_bytes();
const DHCP_SERVER: [u8; 2] = 67u16.to_be_bytes();

pub fn at_the_machine(mut ctx: TcContext, config: &Config) -> i32 {
    let ifindex = packet::fields(&ctx).ifindex;
    let Some(tap) = maps::tap(ifindex) else {
        return Decision::Drop(Reason::NoTap).conclude(&ctx, config);
    };
    let Some(frame) = Frame::headers(&ctx) else {
        return Decision::Drop(Reason::Short).conclude(&ctx, config);
    };
    let Some(ethernet) = frame.ethernet() else {
        return Decision::Drop(Reason::Short).conclude(&ctx, config);
    };
    let decision = if same(&ethernet.kind, &ARP) {
        arp::answer(frame, config, tap.address, ifindex)
    } else if !same(&ethernet.kind, &IPV4) {
        Decision::Drop(Reason::NotIpv4)
    } else if let Some(packet) = frame.ipv4() {
        if asks_settings(&packet) {
            let action = dhcp::answer(&mut ctx, config, ifindex, tap.address);
            maps::trace(
                config,
                Trace {
                    action: action as u32,
                    ifindex: if action == TC_ACT_REDIRECT {
                        ifindex
                    } else {
                        0
                    },
                    reason: reason::DHCP,
                    ..Trace::default()
                },
            );
            return action;
        }
        route(frame, &packet, config, tap.address, ethernet.source)
    } else {
        Decision::Drop(Reason::Short)
    };
    decision.conclude(&ctx, config)
}

fn asks_settings(packet: &Packet) -> bool {
    packet.ip.protocol == protocol::UDP
        && packet.ports().is_some_and(|ports| {
            same(&ports.source, &DHCP_CLIENT) && same(&ports.destination, &DHCP_SERVER)
        })
}

fn route(
    frame: Frame,
    packet: &Packet,
    config: &Config,
    own: Address,
    sender_hardware: Hardware,
) -> Decision {
    let source = packet.ip.source;
    if !same(&source, &own) || !same(&sender_hardware, &hardware(own)) {
        return Decision::Drop(Reason::Spoofed);
    }
    maps::seen(source);
    let destination = packet.ip.destination;
    if let Some(net) = maps::net(destination) {
        let one_network = maps::net(source).is_some_and(|sender| sender.network == net.network);
        if !one_network {
            return Decision::Drop(Reason::OtherNetwork);
        }
        return deliver::to_net(frame, config, &net, destination, wrapped::NORMAL);
    }
    if maps::is_this_host(destination) {
        return Decision::Host;
    }
    if let Some(host) = maps::host(destination) {
        return Decision::Wrap {
            remote: host.underlay,
            wrapped: wrapped::NORMAL,
        };
    }
    let ports = packet.ports();
    if let Some(ports) = ports {
        let key = PortKey {
            address: source,
            port: ports.source,
            protocol: packet.ip.protocol,
            _pad: 0,
        };
        if let Some(reply) = maps::reply(&key) {
            return Decision::Wrap {
                remote: reply.ingress,
                wrapped: wrapped::NORMAL,
            };
        }
    }
    let leaving = Leaving {
        destination,
        protocol: packet.ip.protocol,
        port: ports.map(|ports| u16::from_be_bytes(ports.destination)),
    };
    if egress::allows(maps::egress(source), &leaving) {
        Decision::Host
    } else {
        Decision::Drop(Reason::Egress)
    }
}
