#![no_std]

pub const GENEVE_PORT: u16 = 6082;

pub const PIN_DIRECTORY: &str = "/sys/fs/bpf/virtax-net";

pub type Address = [u8; 4];
pub type Hardware = [u8; 6];

pub const fn hardware(address: Address) -> Hardware {
    [0x02, 0x00, address[0], address[1], address[2], address[3]]
}

pub mod wrapped {
    pub const NORMAL: u32 = 1;
    pub const SENT_ON: u32 = 2;
}

pub mod place {
    pub const HERE: u8 = 1;
    pub const THERE: u8 = 2;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Net {
    pub network: u64,
    pub at: u64,
    pub place: u32,
    pub kind: u8,
    pub moved: u8,
    pub _pad: [u8; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tap {
    pub address: Address,
}

pub mod host {
    pub const THIS: u8 = 1;
    pub const WORKER: u8 = 2;
    pub const INGRESS: u8 = 3;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Host {
    pub underlay: Address,
    pub kind: u8,
    pub _pad: [u8; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PortKey {
    pub address: Address,
    pub port: [u8; 2],
    pub protocol: u8,
    pub _pad: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub ingress: Address,
}

pub const MOST_BLOCKS: usize = 16;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    pub address: Address,
    pub mask: Address,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Public {
    pub address: Address,
    pub port: [u8; 2],
    pub everyone: u8,
    pub count: u8,
    pub from: [Block; MOST_BLOCKS],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Back {
    pub address: Address,
    pub port: [u8; 2],
    pub _pad: [u8; 2],
}

pub mod verdict {
    pub const EVERYTHING: u8 = 1;
    pub const NOTHING: u8 = 2;
    pub const RULES: u8 = 3;
}

pub mod protocol {
    pub const ANY: u8 = 0;
    pub const ICMP: u8 = 1;
    pub const TCP: u8 = 6;
    pub const UDP: u8 = 17;
}

pub const MOST_RULES: usize = 32;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    pub block: Block,
    pub first: u16,
    pub last: u16,
    pub protocol: u8,
    pub allow: u8,
    pub _pad: [u8; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Egress {
    pub verdict: u8,
    pub count: u8,
    pub _pad: [u8; 2],
    pub rules: [Rule; MOST_RULES],
}

pub const MOST_NAME_SERVERS: usize = 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub gateway: Address,
    pub this: Address,
    pub tunnel: u32,
    pub mtu: u16,
    pub servers: u8,
    pub flags: u8,
    pub name_servers: [Address; MOST_NAME_SERVERS],
}

pub mod flags {
    pub const TRACE: u8 = 1;
}

pub mod names {
    pub const NETS: &str = "VIRTAX_NETS";
    pub const TAPS: &str = "VIRTAX_TAPS";
    pub const HOSTS: &str = "VIRTAX_HOSTS";
    pub const UNDERLAYS: &str = "VIRTAX_UNDER";
    pub const SERVICES: &str = "VIRTAX_SERVICES";
    pub const REPLIES: &str = "VIRTAX_REPLIES";
    pub const PUBLIC: &str = "VIRTAX_PUBLIC";
    pub const BACK: &str = "VIRTAX_BACK";
    pub const EGRESS: &str = "VIRTAX_EGRESS";
    pub const SEEN: &str = "VIRTAX_SEEN";
    pub const CONFIG: &str = "VIRTAX_CONFIG";
    pub const TRACE: &str = "VIRTAX_TRACE";
}

pub mod most {
    pub const NETS: u32 = 262_144;
    pub const TAPS: u32 = 16_384;
    pub const HOSTS: u32 = 4_096;
    pub const SERVICES: u32 = 256;
    pub const PORTS: u32 = 65_536;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Trace {
    pub action: u32,
    pub ifindex: u32,
    pub remote: Address,
    pub wrapped: u32,
    pub reason: u32,
}

pub mod reason {
    pub const NONE: u32 = 0;
    pub const SHORT: u32 = 1;
    pub const NOT_IPV4: u32 = 2;
    pub const NO_TAP: u32 = 3;
    pub const SPOOFED: u32 = 4;
    pub const ARP: u32 = 5;
    pub const OTHER_NETWORK: u32 = 6;
    pub const UNKNOWN_SOURCE: u32 = 7;
    pub const SENT_ON_TWICE: u32 = 8;
    pub const EGRESS: u32 = 9;
    pub const NO_ROUTE: u32 = 10;
    pub const NOT_WRAPPED: u32 = 11;
    pub const WRAPPING: u32 = 12;
    pub const DHCP: u32 = 13;
}

#[cfg(feature = "user")]
mod user {
    use super::{Back, Config, Egress, Host, Net, PortKey, Public, Reply, Tap, Trace};

    macro_rules! pod {
        ($($t:ty),*) => {$(
            // SAFETY: every type here is repr(C), made of integers and byte arrays only, with every padding byte a named field.
            unsafe impl aya::Pod for $t {}
        )*};
    }

    pod!(
        Net, Tap, Host, PortKey, Reply, Public, Back, Egress, Config, Trace
    );
}
