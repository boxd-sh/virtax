use aya_ebpf::bindings::TC_ACT_SHOT;
use aya_ebpf::helpers::bpf_redirect;
use aya_ebpf::programs::TcContext;
use virtax_network_maps::{Address, Config, Hardware, MOST_NAME_SERVERS, hardware};

const ETHERNET: usize = 0;
const IP: usize = ETHERNET + 14;
const UDP: usize = IP + 20;
const BOOTP: usize = UDP + 8;
const XID: usize = BOOTP + 4;
const FLAGS: usize = BOOTP + 10;
const CIADDR: usize = BOOTP + 12;
const CHADDR: usize = BOOTP + 28;
const SNAME: usize = CHADDR + 16;
const COOKIE: usize = BOOTP + 236;
const OPTIONS: usize = COOKIE + 4;
// RFC 951: the vendor area of a BOOTP message is at least 64 bytes, so a message is at least 300 bytes.
const VENDOR: usize = 64;
const ANSWER: usize = COOKIE + VENDOR;
const NAMES: usize = COOKIE - SNAME;
const ZEROS: usize = 64;

// RFC 2131: the magic cookie that starts the options.
const MAGIC: [u8; 4] = [99, 130, 83, 99];
const BROADCAST: u8 = 0x80;
const IHL_5: u8 = 0x45;
const TTL: u8 = 64;
const UDP_PROTOCOL: u8 = 17;
const SERVER_PORT: u8 = 67;
const CLIENT_PORT: u8 = 68;

const BOOTREQUEST: u8 = 1;
const BOOTREPLY: u8 = 2;
const ETHERNET_HARDWARE: u8 = 1;
const ETHERNET_LENGTH: u8 = 6;

const PAD: u8 = 0;
const SUBNET_MASK: u8 = 1;
const ROUTER: u8 = 3;
const DOMAIN_NAME_SERVER: u8 = 6;
const INTERFACE_MTU: u8 = 26;
const REQUESTED_ADDRESS: u8 = 50;
const LEASE_TIME: u8 = 51;
const MESSAGE_TYPE: u8 = 53;
const SERVER_IDENTIFIER: u8 = 54;
const END: u8 = 255;

const DISCOVER: u8 = 1;
const OFFER: u8 = 2;
const REQUEST: u8 = 3;
const ACK: u8 = 5;
const NAK: u8 = 6;

const MOST_OPTIONS: usize = 64;
const MOST_PREFIX: u32 = 30;
const EVERYWHERE: Address = [255; 4];
const NOWHERE: Address = [0; 4];
const EVERYONE: Hardware = [0xff; 6];
const FOREVER: [u8; 4] = [0xff; 4];

#[derive(Clone, Copy)]
enum Answer {
    Offer,
    Ack,
    Nak,
}

impl Answer {
    const fn kind(self) -> u8 {
        match self {
            Self::Offer => OFFER,
            Self::Ack => ACK,
            Self::Nak => NAK,
        }
    }
}

struct Question {
    xid: [u8; 4],
    flags: [u8; 2],
    ciaddr: Address,
    chaddr: Hardware,
}

pub fn answer(ctx: &mut TcContext, config: &Config, ifindex: u32, address: Address) -> i32 {
    let Some((question, answer)) = ask(ctx, address) else {
        return TC_ACT_SHOT;
    };
    if write(ctx, config, address, &question, answer).is_none() {
        return TC_ACT_SHOT;
    }
    // SAFETY: bpf_redirect only records the target device; it is valid in a tc program for any ifindex.
    let action = unsafe { bpf_redirect(ifindex, 0) };
    i32::try_from(action).unwrap_or(TC_ACT_SHOT)
}

fn ask(ctx: &TcContext, address: Address) -> Option<(Question, Answer)> {
    if (ctx.len() as usize) < OPTIONS || ctx.load::<u8>(IP).ok()? != IHL_5 {
        return None;
    }
    let [op, htype, hlen, _] = ctx.load::<[u8; 4]>(BOOTP).ok()?;
    if op != BOOTREQUEST || htype != ETHERNET_HARDWARE || hlen != ETHERNET_LENGTH {
        return None;
    }
    if ctx.load::<[u8; 4]>(COOKIE).ok()? != MAGIC {
        return None;
    }
    let question = Question {
        xid: ctx.load(XID).ok()?,
        flags: ctx.load(FLAGS).ok()?,
        ciaddr: ctx.load(CIADDR).ok()?,
        chaddr: ctx.load(CHADDR).ok()?,
    };
    let (kind, requested) = options(ctx);
    let answer = match kind? {
        DISCOVER => Answer::Offer,
        REQUEST if requested.unwrap_or(question.ciaddr) == address => Answer::Ack,
        REQUEST => Answer::Nak,
        _ => return None,
    };
    Some((question, answer))
}

struct Walk {
    at: usize,
    kind: Option<u8>,
    requested: Option<Address>,
}

fn options(ctx: &TcContext) -> (Option<u8>, Option<Address>) {
    let mut walk = Walk {
        at: OPTIONS,
        kind: None,
        requested: None,
    };
    for _ in 0..MOST_OPTIONS {
        if step(ctx, &mut walk).is_none() {
            break;
        }
    }
    (walk.kind, walk.requested)
}

fn step(ctx: &TcContext, walk: &mut Walk) -> Option<()> {
    let code = ctx.load::<u8>(walk.at).ok()?;
    match code {
        PAD => {
            walk.at += 1;
            return Some(());
        }
        END => return None,
        _ => {}
    }
    let length = ctx.load::<u8>(walk.at + 1).ok()?;
    match (code, length) {
        (MESSAGE_TYPE, 1) => walk.kind = ctx.load::<u8>(walk.at + 2).ok(),
        (REQUESTED_ADDRESS, 4) => walk.requested = ctx.load::<Address>(walk.at + 2).ok(),
        _ => {}
    }
    walk.at += 2 + usize::from(length);
    Some(())
}

fn write(
    ctx: &TcContext,
    config: &Config,
    address: Address,
    question: &Question,
    answer: Answer,
) -> Option<()> {
    let broadcast = matches!(answer, Answer::Nak) || question.flags[0] & BROADCAST != 0;
    let (to, toward) = if broadcast {
        (EVERYONE, EVERYWHERE)
    } else {
        (question.chaddr, address)
    };
    let (yiaddr, ciaddr) = match answer {
        Answer::Offer => (address, NOWHERE),
        Answer::Ack => (address, question.ciaddr),
        Answer::Nak => (NOWHERE, NOWHERE),
    };
    ctx.change_tail(ANSWER as u32, 0).ok()?;

    let from = hardware(config.gateway);
    let mut ethernet = [0u8; 14];
    ethernet[..6].copy_from_slice(&to);
    ethernet[6..12].copy_from_slice(&from);
    ethernet[12..].copy_from_slice(&[0x08, 0x00]);
    ctx.store(ETHERNET, &ethernet, 0).ok()?;

    let mut ip = [0u8; 20];
    ip[0] = IHL_5;
    ip[2..4].copy_from_slice(&((ANSWER - IP) as u16).to_be_bytes());
    ip[8] = TTL;
    ip[9] = UDP_PROTOCOL;
    ip[12..16].copy_from_slice(&config.gateway);
    ip[16..20].copy_from_slice(&toward);
    let sum = checksum(&ip);
    ip[10..12].copy_from_slice(&sum);
    ctx.store(IP, &ip, 0).ok()?;

    let mut udp = [0u8; 8];
    udp[1] = SERVER_PORT;
    udp[3] = CLIENT_PORT;
    udp[4..6].copy_from_slice(&((ANSWER - UDP) as u16).to_be_bytes());
    ctx.store(UDP, &udp, 0).ok()?;

    let mut bootp = [0u8; SNAME - BOOTP];
    bootp[0] = BOOTREPLY;
    bootp[1] = ETHERNET_HARDWARE;
    bootp[2] = ETHERNET_LENGTH;
    bootp[4..8].copy_from_slice(&question.xid);
    bootp[10..12].copy_from_slice(&question.flags);
    bootp[12..16].copy_from_slice(&ciaddr);
    bootp[16..20].copy_from_slice(&yiaddr);
    bootp[28..34].copy_from_slice(&question.chaddr);
    ctx.store(BOOTP, &bootp, 0).ok()?;

    let zeros = [0u8; ZEROS];
    for part in 0..NAMES / ZEROS {
        ctx.store(SNAME + part * ZEROS, &zeros, 0).ok()?;
    }

    let vendor = vendor(config, address, answer);
    ctx.store(COOKIE, &vendor, 0).ok()
}

fn vendor(config: &Config, address: Address, answer: Answer) -> [u8; VENDOR] {
    let mut vendor = [0u8; VENDOR];
    vendor[..4].copy_from_slice(&MAGIC);
    vendor[4..7].copy_from_slice(&[MESSAGE_TYPE, 1, answer.kind()]);
    vendor[7..9].copy_from_slice(&[SERVER_IDENTIFIER, 4]);
    vendor[9..13].copy_from_slice(&config.gateway);
    if matches!(answer, Answer::Nak) {
        vendor[13] = END;
        return vendor;
    }
    vendor[13..15].copy_from_slice(&[LEASE_TIME, 4]);
    vendor[15..19].copy_from_slice(&FOREVER);
    vendor[19..21].copy_from_slice(&[SUBNET_MASK, 4]);
    vendor[21..25].copy_from_slice(&mask(address, config.gateway));
    vendor[25..27].copy_from_slice(&[ROUTER, 4]);
    vendor[27..31].copy_from_slice(&config.gateway);
    vendor[31..33].copy_from_slice(&[INTERFACE_MTU, 2]);
    vendor[33..35].copy_from_slice(&config.mtu.to_be_bytes());
    let servers = usize::from(config.servers).min(MOST_NAME_SERVERS);
    let end = if servers == 0 {
        35
    } else {
        vendor[35] = DOMAIN_NAME_SERVER;
        vendor[36] = (servers * 4) as u8;
        for (slot, server) in config.name_servers.iter().take(servers).enumerate() {
            vendor[37 + slot * 4..41 + slot * 4].copy_from_slice(server);
        }
        37 + servers * 4
    };
    if let Some(last) = vendor.get_mut(end) {
        *last = END;
    }
    vendor
}

fn mask(address: Address, gateway: Address) -> Address {
    let address = u32::from_be_bytes(address);
    let gateway = u32::from_be_bytes(gateway);
    let length = (address ^ gateway)
        .leading_zeros()
        .min(MOST_PREFIX)
        .min(31u32.saturating_sub(uniform(address)))
        .min(31u32.saturating_sub(uniform(gateway)));
    u32::MAX.checked_shl(32 - length).unwrap_or(0).to_be_bytes()
}

const fn uniform(address: u32) -> u32 {
    if address & 1 == 0 {
        address.trailing_zeros()
    } else {
        address.trailing_ones()
    }
}

fn checksum(header: &[u8; 20]) -> [u8; 2] {
    let mut sum = 0u32;
    for pair in header.as_chunks::<2>().0 {
        sum += u32::from(u16::from_be_bytes(*pair));
    }
    sum = (sum & 0xffff) + (sum >> 16);
    sum = (sum & 0xffff) + (sum >> 16);
    (!(sum as u16)).to_be_bytes()
}
