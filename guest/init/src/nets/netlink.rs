use std::io;
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

const RTM_NEWLINK: u16 = 16;
const RTM_GETLINK: u16 = 18;
const RTM_NEWADDR: u16 = 20;
const RTM_DELADDR: u16 = 21;
const RTM_GETADDR: u16 = 22;
const RTM_NEWROUTE: u16 = 24;
const RTM_DELROUTE: u16 = 25;
const RTM_GETROUTE: u16 = 26;
const RTM_NEWRULE: u16 = 32;
const RTM_DELRULE: u16 = 33;
const RTM_GETRULE: u16 = 34;

const NLM_F_REQUEST: u16 = 0x1;
const NLM_F_ACK: u16 = 0x4;
const NLM_F_REPLACE: u16 = 0x100;
const NLM_F_CREATE: u16 = 0x400;
const NLM_F_DUMP: u16 = 0x300;

const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;

const IFLA_ADDRESS: u16 = 1;
const IFLA_MTU: u16 = 4;
const IFLA_LINK: u16 = 5;
const IFLA_MASTER: u16 = 10;
const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const RTA_DST: u16 = 1;
const RTA_OIF: u16 = 4;
const RTA_GATEWAY: u16 = 5;
const RTA_TABLE: u16 = 15;
const FRA_SRC: u16 = 2;
const FRA_PRIORITY: u16 = 6;
const FRA_TABLE: u16 = 15;
const FRA_PROTOCOL: u16 = 21;

const RT_TABLE_UNSPEC: u8 = 0;
const RT_TABLE_MAIN: u8 = 254;
const FR_ACT_TO_TBL: u8 = 1;
const RTPROT_STATIC: u8 = 4;
/// What init marks the rules and routes it makes for later nets with, so that
/// it lists, changes and drops only those, and never a rule or a route the
/// machine made itself. No program registers it (iproute2's rt_protos).
const RTPROT_INIT: u8 = 0x76;
const RT_SCOPE_UNIVERSE: u8 = 0;
const RT_SCOPE_LINK: u8 = 253;
/// Any scope, for a route that is dropped, as `ip route del` asks.
const RT_SCOPE_NOWHERE: u8 = 255;
const RTN_UNICAST: u8 = 1;
const RTNH_F_ONLINK: u32 = 4;

const HEADER: usize = 16;

pub struct Netlink {
    socket: OwnedFd,
    sequence: u32,
}

struct Message {
    bytes: Vec<u8>,
}

impl Message {
    fn new(kind: u16, flags: u16, body: &[u8]) -> Self {
        let mut bytes = vec![0; HEADER];
        bytes[4..6].copy_from_slice(&kind.to_ne_bytes());
        bytes[6..8].copy_from_slice(&flags.to_ne_bytes());
        bytes.extend_from_slice(body);
        Self { bytes }
    }

    fn attribute(mut self, kind: u16, value: &[u8]) -> Self {
        let length = 4 + value.len();
        self.bytes
            .extend_from_slice(&u16::try_from(length).unwrap_or(u16::MAX).to_ne_bytes());
        self.bytes.extend_from_slice(&kind.to_ne_bytes());
        self.bytes.extend_from_slice(value);
        self.bytes.resize(self.bytes.len().next_multiple_of(4), 0);
        self
    }

    fn sealed(mut self, sequence: u32) -> Vec<u8> {
        let length = u32::try_from(self.bytes.len()).unwrap_or(u32::MAX);
        self.bytes[0..4].copy_from_slice(&length.to_ne_bytes());
        self.bytes[8..12].copy_from_slice(&sequence.to_ne_bytes());
        self.bytes
    }
}

fn link_body(index: u32, flags: u32, change: u32) -> Vec<u8> {
    let mut body = vec![0; 16];
    body[0] = u8::try_from(libc::AF_UNSPEC).unwrap_or(0);
    body[4..8].copy_from_slice(&index.to_ne_bytes());
    body[8..12].copy_from_slice(&flags.to_ne_bytes());
    body[12..16].copy_from_slice(&change.to_ne_bytes());
    body
}

fn address_body(index: u32, prefix: u8) -> Vec<u8> {
    let mut body = vec![0; 8];
    body[0] = u8::try_from(libc::AF_INET).unwrap_or(2);
    body[1] = prefix;
    body[3] = RT_SCOPE_UNIVERSE;
    body[4..8].copy_from_slice(&index.to_ne_bytes());
    body
}

/// The routing table a route goes in: the main one, or one of init's own,
/// which is named by its number in an attribute of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Table {
    Main,
    Own(u32),
}

impl Table {
    fn number(self) -> u32 {
        match self {
            Self::Main => u32::from(RT_TABLE_MAIN),
            Self::Own(number) => number,
        }
    }

    /// What a route init puts here is marked with: the main table's routes
    /// of the first net as they always were, init's own mark elsewhere.
    fn protocol(self) -> u8 {
        match self {
            Self::Main => RTPROT_STATIC,
            Self::Own(_) => RTPROT_INIT,
        }
    }
}

/// A route a table has, by where it goes, and whether init made it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Present {
    pub to: (Ipv4Addr, u8),
    pub by_init: bool,
}

fn route_body(destination: u8, scope: u8, flags: u32, table: Table, protocol: u8) -> Vec<u8> {
    let mut body = vec![0; 12];
    body[0] = u8::try_from(libc::AF_INET).unwrap_or(2);
    body[1] = destination;
    body[4] = match table {
        Table::Main => RT_TABLE_MAIN,
        Table::Own(_) => RT_TABLE_UNSPEC,
    };
    body[5] = protocol;
    body[6] = scope;
    body[7] = RTN_UNICAST;
    body[8..12].copy_from_slice(&flags.to_ne_bytes());
    body
}

fn route(message: Message, table: Table) -> Message {
    match table {
        Table::Main => message,
        Table::Own(number) => message.attribute(RTA_TABLE, &number.to_ne_bytes()),
    }
}

fn rule_body(source: u8) -> Vec<u8> {
    let mut body = vec![0; 12];
    body[0] = u8::try_from(libc::AF_INET).unwrap_or(2);
    body[2] = source;
    body[7] = FR_ACT_TO_TBL;
    body
}

/// An interface's place among the others: the device it is made over (a
/// VLAN's or an ipvlan's parent), and the one it is a port of (a bond's or a
/// bridge's), when it has them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub index: u32,
    pub over: Option<u32>,
    pub master: Option<u32>,
}

/// A rule "from this address, look in this table", as the kernel lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    pub from: Ipv4Addr,
    pub table: u32,
    pub priority: u32,
}

fn read_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn read_i32(bytes: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn messages(mut bytes: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let length = usize::try_from(read_u32(bytes, 0)?).ok()?;
        let kind = read_u16(bytes, 4)?;
        if length < HEADER || length > bytes.len() {
            return None;
        }
        let body = &bytes[HEADER..length];
        bytes = bytes.get(length.next_multiple_of(4)..).unwrap_or_default();
        Some((kind, body))
    })
}

fn attributes(mut bytes: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let length = usize::from(read_u16(bytes, 0)?);
        let kind = read_u16(bytes, 2)?;
        if length < 4 || length > bytes.len() {
            return None;
        }
        let value = &bytes[4..length];
        bytes = bytes.get(length.next_multiple_of(4)..).unwrap_or_default();
        Some((kind, value))
    })
}

impl Netlink {
    pub fn open() -> io::Result<Self> {
        // SAFETY: socket takes no pointers.
        let fd = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                libc::NETLINK_ROUTE,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: socket returned a new descriptor that nothing else owns.
        let socket = unsafe { OwnedFd::from_raw_fd(fd) };
        Ok(Self {
            socket,
            sequence: 0,
        })
    }

    fn send(&mut self, message: Message) -> io::Result<u32> {
        self.sequence = self.sequence.wrapping_add(1);
        let bytes = message.sealed(self.sequence);
        // SAFETY: the buffer is valid for its length; the kernel is the destination by default.
        let sent = unsafe {
            libc::send(
                self.socket.as_raw_fd(),
                bytes.as_ptr().cast(),
                bytes.len(),
                0,
            )
        };
        if sent < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(self.sequence)
    }

    fn receive(&self) -> io::Result<Vec<u8>> {
        let mut buffer = vec![0u8; 64 << 10];
        // SAFETY: the buffer is valid and writable for its length.
        let received = unsafe {
            libc::recv(
                self.socket.as_raw_fd(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                0,
            )
        };
        if received < 0 {
            return Err(io::Error::last_os_error());
        }
        buffer.truncate(usize::try_from(received).unwrap_or(0));
        Ok(buffer)
    }

    fn ask(&mut self, message: Message) -> io::Result<()> {
        let sequence = self.send(message)?;
        loop {
            let bytes = self.receive()?;
            for (kind, body) in messages(&bytes) {
                if kind == NLMSG_ERROR {
                    let code = read_i32(body, 0).unwrap_or(0);
                    let answered = read_u32(body, 12).unwrap_or(sequence);
                    if answered != sequence {
                        continue;
                    }
                    return match code {
                        0 => Ok(()),
                        code => Err(io::Error::from_raw_os_error(-code)),
                    };
                }
            }
        }
    }

    pub fn link(&mut self, index: u32, up: bool) -> io::Result<()> {
        let flags = if up { libc::IFF_UP as u32 } else { 0 };
        self.ask(Message::new(
            RTM_NEWLINK,
            NLM_F_REQUEST | NLM_F_ACK,
            &link_body(index, flags, libc::IFF_UP as u32),
        ))
    }

    pub fn hardware(&mut self, index: u32, mac: [u8; 6]) -> io::Result<()> {
        self.ask(
            Message::new(
                RTM_NEWLINK,
                NLM_F_REQUEST | NLM_F_ACK,
                &link_body(index, 0, 0),
            )
            .attribute(IFLA_ADDRESS, &mac),
        )
    }

    pub fn largest(&mut self, index: u32, bytes: u32) -> io::Result<()> {
        self.ask(
            Message::new(
                RTM_NEWLINK,
                NLM_F_REQUEST | NLM_F_ACK,
                &link_body(index, 0, 0),
            )
            .attribute(IFLA_MTU, &bytes.to_ne_bytes()),
        )
    }

    pub fn addresses(&mut self, index: u32) -> io::Result<Vec<(Ipv4Addr, u8)>> {
        let sequence = self.send(Message::new(
            RTM_GETADDR,
            NLM_F_REQUEST | NLM_F_DUMP,
            &address_body(0, 0),
        ))?;
        let mut found = Vec::new();
        loop {
            let bytes = self.receive()?;
            for (kind, body) in messages(&bytes) {
                match kind {
                    NLMSG_DONE => return Ok(found),
                    NLMSG_ERROR => {
                        let code = read_i32(body, 0).unwrap_or(0);
                        if code != 0 && read_u32(body, 12) == Some(sequence) {
                            return Err(io::Error::from_raw_os_error(-code));
                        }
                    }
                    RTM_NEWADDR => {
                        let family = body.first().copied();
                        let prefix = body.get(1).copied().unwrap_or(0);
                        if family != u8::try_from(libc::AF_INET).ok()
                            || read_u32(body, 4) != Some(index)
                        {
                            continue;
                        }
                        let local = attributes(body.get(8..).unwrap_or_default())
                            .find(|(kind, value)| *kind == IFA_LOCAL && value.len() == 4)
                            .and_then(|(_, value)| <[u8; 4]>::try_from(value).ok());
                        if let Some(octets) = local {
                            found.push((Ipv4Addr::from(octets), prefix));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn forget(&mut self, index: u32, address: Ipv4Addr, prefix: u8) -> io::Result<()> {
        self.ask(
            Message::new(
                RTM_DELADDR,
                NLM_F_REQUEST | NLM_F_ACK,
                &address_body(index, prefix),
            )
            .attribute(IFA_LOCAL, &address.octets())
            .attribute(IFA_ADDRESS, &address.octets()),
        )
    }

    pub fn alone(&mut self, index: u32, address: Ipv4Addr) -> io::Result<()> {
        self.ask(
            Message::new(
                RTM_NEWADDR,
                NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_REPLACE,
                &address_body(index, 32),
            )
            .attribute(IFA_LOCAL, &address.octets())
            .attribute(IFA_ADDRESS, &address.octets()),
        )
    }

    pub fn on_link(&mut self, index: u32, gateway: Ipv4Addr, table: Table) -> io::Result<()> {
        self.ask(route(
            Message::new(
                RTM_NEWROUTE,
                NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_REPLACE,
                &route_body(32, RT_SCOPE_LINK, 0, table, table.protocol()),
            )
            .attribute(RTA_DST, &gateway.octets())
            .attribute(RTA_OIF, &index.to_ne_bytes()),
            table,
        ))
    }

    pub fn through(&mut self, index: u32, gateway: Ipv4Addr, table: Table) -> io::Result<()> {
        self.ask(route(
            Message::new(
                RTM_NEWROUTE,
                NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_REPLACE,
                &route_body(0, RT_SCOPE_UNIVERSE, RTNH_F_ONLINK, table, table.protocol()),
            )
            .attribute(RTA_GATEWAY, &gateway.octets())
            .attribute(RTA_OIF, &index.to_ne_bytes()),
            table,
        ))
    }

    /// A route in the main table to `block` through `gateway` on the
    /// interface `index`.
    pub fn toward(
        &mut self,
        index: u32,
        block: (Ipv4Addr, u8),
        gateway: Ipv4Addr,
    ) -> io::Result<()> {
        let (address, prefix) = block;
        self.ask(
            Message::new(
                RTM_NEWROUTE,
                NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_REPLACE,
                &route_body(
                    prefix,
                    RT_SCOPE_UNIVERSE,
                    RTNH_F_ONLINK,
                    Table::Main,
                    RTPROT_INIT,
                ),
            )
            .attribute(RTA_DST, &address.octets())
            .attribute(RTA_GATEWAY, &gateway.octets())
            .attribute(RTA_OIF, &index.to_ne_bytes()),
        )
    }

    /// Every interface, with the device it is over and its master.
    pub fn links(&mut self) -> io::Result<Vec<Link>> {
        let sequence = self.send(Message::new(
            RTM_GETLINK,
            NLM_F_REQUEST | NLM_F_DUMP,
            &link_body(0, 0, 0),
        ))?;
        let mut found = Vec::new();
        loop {
            let bytes = self.receive()?;
            for (kind, body) in messages(&bytes) {
                match kind {
                    NLMSG_DONE => return Ok(found),
                    NLMSG_ERROR => {
                        let code = read_i32(body, 0).unwrap_or(0);
                        if code != 0 && read_u32(body, 12) == Some(sequence) {
                            return Err(io::Error::from_raw_os_error(-code));
                        }
                    }
                    RTM_NEWLINK => {
                        let Some(index) = read_u32(body, 4) else {
                            continue;
                        };
                        let mut link = Link {
                            index,
                            over: None,
                            master: None,
                        };
                        for (kind, value) in attributes(body.get(16..).unwrap_or_default()) {
                            let number = read_u32(value, 0).filter(|number| *number != 0);
                            match kind {
                                IFLA_LINK => link.over = number.filter(|number| *number != index),
                                IFLA_MASTER => link.master = number,
                                _ => {}
                            }
                        }
                        found.push(link);
                    }
                    _ => {}
                }
            }
        }
    }

    /// Drops init's route to `to` in `table` out through the interface `out`:
    /// only one init made (its mark) through that interface is dropped, and
    /// one already gone is no error.
    pub fn drop_route(&mut self, table: Table, to: (Ipv4Addr, u8), out: u32) -> io::Result<()> {
        let (address, prefix) = to;
        let message = route(
            Message::new(
                RTM_DELROUTE,
                NLM_F_REQUEST | NLM_F_ACK,
                &route_body(prefix, RT_SCOPE_NOWHERE, 0, table, RTPROT_INIT),
            )
            .attribute(RTA_OIF, &out.to_ne_bytes()),
            table,
        );
        let message = match prefix {
            0 => message,
            _ => message.attribute(RTA_DST, &address.octets()),
        };
        match self.ask(message) {
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(()),
            done => done,
        }
    }

    /// Every IPv4 route of `table`.
    pub fn routes(&mut self, table: Table) -> io::Result<Vec<Present>> {
        let sequence = self.send(Message::new(
            RTM_GETROUTE,
            NLM_F_REQUEST | NLM_F_DUMP,
            &route_body(0, 0, 0, Table::Main, 0),
        ))?;
        let mut found = Vec::new();
        loop {
            let bytes = self.receive()?;
            for (kind, body) in messages(&bytes) {
                match kind {
                    NLMSG_DONE => return Ok(found),
                    NLMSG_ERROR => {
                        let code = read_i32(body, 0).unwrap_or(0);
                        if code != 0 && read_u32(body, 12) == Some(sequence) {
                            return Err(io::Error::from_raw_os_error(-code));
                        }
                    }
                    RTM_NEWROUTE => {
                        if body.first().copied() != u8::try_from(libc::AF_INET).ok() {
                            continue;
                        }
                        let prefix = body.get(1).copied().unwrap_or(0);
                        let protocol = body.get(5).copied().unwrap_or(0);
                        let mut number = body.get(4).copied().map(u32::from);
                        let mut to = Ipv4Addr::UNSPECIFIED;
                        for (kind, value) in attributes(body.get(12..).unwrap_or_default()) {
                            match kind {
                                RTA_DST => {
                                    if let Ok(octets) = <[u8; 4]>::try_from(value) {
                                        to = Ipv4Addr::from(octets);
                                    }
                                }
                                RTA_TABLE => number = read_u32(value, 0),
                                _ => {}
                            }
                        }
                        if number == Some(table.number()) {
                            found.push(Present {
                                to: (to, prefix),
                                by_init: protocol == RTPROT_INIT,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Every IPv4 rule init made, by its mark: what comes from one address
    /// goes to one of init's tables. A rule without the mark is never listed.
    pub fn rules(&mut self) -> io::Result<Vec<Rule>> {
        let sequence = self.send(Message::new(
            RTM_GETRULE,
            NLM_F_REQUEST | NLM_F_DUMP,
            &rule_body(0),
        ))?;
        let mut found = Vec::new();
        loop {
            let bytes = self.receive()?;
            for (kind, body) in messages(&bytes) {
                match kind {
                    NLMSG_DONE => return Ok(found),
                    NLMSG_ERROR => {
                        let code = read_i32(body, 0).unwrap_or(0);
                        if code != 0 && read_u32(body, 12) == Some(sequence) {
                            return Err(io::Error::from_raw_os_error(-code));
                        }
                    }
                    RTM_NEWRULE => {
                        if body.first().copied() != u8::try_from(libc::AF_INET).ok()
                            || body.get(2).copied() != Some(32)
                        {
                            continue;
                        }
                        let mut table = body.get(4).copied().map(u32::from);
                        let mut from = None;
                        let mut priority = 0;
                        let mut protocol = 0;
                        for (kind, value) in attributes(body.get(12..).unwrap_or_default()) {
                            match kind {
                                FRA_SRC => {
                                    from = <[u8; 4]>::try_from(value).ok().map(Ipv4Addr::from);
                                }
                                FRA_TABLE => table = read_u32(value, 0),
                                FRA_PRIORITY => priority = read_u32(value, 0).unwrap_or(0),
                                FRA_PROTOCOL => protocol = value.first().copied().unwrap_or(0),
                                _ => {}
                            }
                        }
                        if protocol != RTPROT_INIT {
                            continue;
                        }
                        if let (Some(from), Some(table)) = (from, table) {
                            found.push(Rule {
                                from,
                                table,
                                priority,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn make_rule(&mut self, rule: Rule) -> io::Result<()> {
        self.ask(Self::rule_message(
            RTM_NEWRULE,
            NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE,
            rule,
        ))
    }

    pub fn drop_rule(&mut self, rule: Rule) -> io::Result<()> {
        self.ask(Self::rule_message(
            RTM_DELRULE,
            NLM_F_REQUEST | NLM_F_ACK,
            rule,
        ))
    }

    fn rule_message(kind: u16, flags: u16, rule: Rule) -> Message {
        Message::new(kind, flags, &rule_body(32))
            .attribute(FRA_SRC, &rule.from.octets())
            .attribute(FRA_TABLE, &rule.table.to_ne_bytes())
            .attribute(FRA_PRIORITY, &rule.priority.to_ne_bytes())
            .attribute(FRA_PROTOCOL, &[RTPROT_INIT])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_sealed_with_its_length_and_sequence() {
        let bytes = Message::new(RTM_NEWADDR, NLM_F_REQUEST, &address_body(3, 32))
            .attribute(IFA_LOCAL, &[10, 0, 0, 2])
            .sealed(7);
        assert_eq!(
            read_u32(&bytes, 0),
            Some(u32::try_from(bytes.len()).unwrap())
        );
        assert_eq!(read_u16(&bytes, 4), Some(RTM_NEWADDR));
        assert_eq!(read_u32(&bytes, 8), Some(7));
        let body = &bytes[HEADER..];
        assert_eq!(body[1], 32);
        assert_eq!(read_u32(body, 4), Some(3));
        let found: Vec<_> = attributes(&body[8..]).collect();
        assert_eq!(found, vec![(IFA_LOCAL, &[10u8, 0, 0, 2][..])]);
    }

    #[test]
    fn messages_are_read_one_after_another() {
        let first = Message::new(RTM_NEWADDR, 0, &[1, 2, 3, 4]).sealed(1);
        let second = Message::new(NLMSG_DONE, 0, &[0; 4]).sealed(2);
        let both = [first, second].concat();
        let kinds: Vec<u16> = messages(&both).map(|(kind, _)| kind).collect();
        assert_eq!(kinds, vec![RTM_NEWADDR, NLMSG_DONE]);
    }
}
