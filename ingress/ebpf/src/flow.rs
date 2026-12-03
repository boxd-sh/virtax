use aya_ebpf::bindings::{BPF_F_MARK_MANGLED_0, BPF_F_PSEUDO_HDR};
use aya_ebpf::programs::TcContext;
use virtax_network_maps::{Address, Back, FlowKey, Hardware, PortKey, protocol};

const IPV4: [u8; 2] = [0x08, 0x00];
const ETHERNET: usize = 14;
const KIND: usize = 12;
const IP_CHECKSUM: usize = ETHERNET + 10;
const IP_SOURCE: usize = ETHERNET + 12;
const IP_DESTINATION: usize = ETHERNET + 16;
const FRAGMENT_OFFSET: u16 = 0x1fff;
const TCP_CHECKSUM: usize = 16;
const UDP_CHECKSUM: usize = 6;
const ADDRESS_SIZE: u64 = 4;
const PORT_SIZE: u64 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
struct Ipv4 {
    version_length: u8,
    service: u8,
    length: [u8; 2],
    identification: [u8; 2],
    fragment: [u8; 2],
    ttl: u8,
    protocol: u8,
    checksum: [u8; 2],
    source: Address,
    destination: Address,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Ports {
    source: [u8; 2],
    destination: [u8; 2],
}

#[derive(Clone, Copy)]
pub enum Transport {
    Tcp,
    Udp,
}

impl Transport {
    fn of(protocol: u8) -> Option<Self> {
        match protocol {
            protocol::TCP => Some(Self::Tcp),
            protocol::UDP => Some(Self::Udp),
            _ => None,
        }
    }

    pub const fn protocol(self) -> u8 {
        match self {
            Self::Tcp => protocol::TCP,
            Self::Udp => protocol::UDP,
        }
    }

    const fn checksum(self) -> usize {
        match self {
            Self::Tcp => TCP_CHECKSUM,
            Self::Udp => UDP_CHECKSUM,
        }
    }

    const fn mangled(self) -> u64 {
        match self {
            Self::Tcp => 0,
            Self::Udp => BPF_F_MARK_MANGLED_0 as u64,
        }
    }
}

#[derive(Clone, Copy)]
pub enum End {
    Source,
    Destination,
}

#[derive(Clone, Copy)]
pub struct Point {
    pub address: Address,
    pub port: [u8; 2],
}

pub struct Flow {
    pub transport: Transport,
    pub source: Point,
    pub destination: Point,
    pub service: u8,
    start: usize,
}

impl Flow {
    pub fn read(ctx: &TcContext) -> Option<Self> {
        let kind: [u8; 2] = ctx.load(KIND).ok()?;
        if kind != IPV4 {
            return None;
        }
        let ip: Ipv4 = ctx.load(ETHERNET).ok()?;
        if ip.version_length >> 4 != 4 {
            return None;
        }
        let header = usize::from(ip.version_length & 0x0f) * 4;
        if header < size_of::<Ipv4>() {
            return None;
        }
        if u16::from_be_bytes(ip.fragment) & FRAGMENT_OFFSET != 0 {
            return None;
        }
        let transport = Transport::of(ip.protocol)?;
        let start = ETHERNET + header;
        let ports: Ports = ctx.load(start).ok()?;
        Some(Self {
            transport,
            source: Point {
                address: ip.source,
                port: ports.source,
            },
            destination: Point {
                address: ip.destination,
                port: ports.destination,
            },
            service: ip.service,
            start,
        })
    }

    pub const fn point(&self, end: End) -> Point {
        match end {
            End::Source => self.source,
            End::Destination => self.destination,
        }
    }

    pub const fn key(&self, end: End) -> PortKey {
        Self::key_of(self.point(end), self.transport)
    }

    pub const fn key_of(point: Point, transport: Transport) -> PortKey {
        PortKey {
            address: point.address,
            port: point.port,
            protocol: transport.protocol(),
            _pad: 0,
        }
    }

    pub fn rewrite(&self, ctx: &TcContext, end: End, to: Point) -> Result<(), ()> {
        let from = self.point(end);
        let (address, port) = match end {
            End::Source => (IP_SOURCE, self.start),
            End::Destination => (IP_DESTINATION, self.start + 2),
        };
        let old = u64::from(u32::from_ne_bytes(from.address));
        let new = u64::from(u32::from_ne_bytes(to.address));
        let checksum = self.start + self.transport.checksum();
        let mangled = self.transport.mangled();
        ctx.l3_csum_replace(IP_CHECKSUM, old, new, ADDRESS_SIZE)
            .map_err(|_| ())?;
        ctx.l4_csum_replace(
            checksum,
            old,
            new,
            u64::from(BPF_F_PSEUDO_HDR) | mangled | ADDRESS_SIZE,
        )
        .map_err(|_| ())?;
        ctx.l4_csum_replace(
            checksum,
            u64::from(u16::from_ne_bytes(from.port)),
            u64::from(u16::from_ne_bytes(to.port)),
            mangled | PORT_SIZE,
        )
        .map_err(|_| ())?;
        ctx.store(address, &to.address, 0).map_err(|_| ())?;
        ctx.store(port, &to.port, 0).map_err(|_| ())
    }
}

pub const fn flow_key(machine: Point, caller: Point, transport: Transport) -> FlowKey {
    FlowKey {
        machine: machine.address,
        caller: caller.address,
        machine_port: machine.port,
        caller_port: caller.port,
        protocol: transport.protocol(),
        _pad: [0; 3],
    }
}

pub const fn back(public: Point) -> Back {
    Back {
        address: public.address,
        port: public.port,
        _pad: [0; 2],
    }
}

pub fn readdress(ctx: &TcContext, destination: Hardware, source: Hardware) -> Result<(), ()> {
    ctx.store(0, &destination, 0).map_err(|_| ())?;
    ctx.store(6, &source, 0).map_err(|_| ())
}
