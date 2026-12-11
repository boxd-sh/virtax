use std::collections::{BTreeMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::{
    Answer, Applied, Refusal, State, described, fresh_id, given, inside_of, machine_at, malformed,
    model, nets, proto, removed, secret_exists, update, within_limits,
};
use proto::certificate::{FromIssuer, FromSecrets, Source};
use proto::dns_record::By;
use proto::host::Dns;
use proto::host_certificate::Choice;

use crate::state::{CertificateByAlone, Certificates, HostByMachine, Hosts, Zones};

const HOST_RECORD_TTL: u64 = 60;
const LAST_PORT: u32 = 65_535;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    first: u128,
    size: u128,
    v6: bool,
}

impl Block {
    pub fn parse(text: &str) -> Option<Self> {
        let (address, length) = match text.split_once('/') {
            Some((address, length)) => (address.parse().ok()?, Some(length.parse().ok()?)),
            None => (text.parse().ok()?, None),
        };
        let (number, bits, v6) = match address {
            IpAddr::V4(v4) => (u128::from(u32::from(v4)), 32u32, false),
            IpAddr::V6(v6) => (u128::from(v6), 128u32, true),
        };
        let length = length.unwrap_or(bits);
        let host_bits = bits.checked_sub(length)?;
        let mask = u128::MAX.checked_shr(128 - host_bits).unwrap_or(0);
        Some(Self {
            first: number & !mask,
            size: mask.saturating_add(1),
            v6,
        })
    }

    fn number(address: IpAddr) -> (u128, bool) {
        match address {
            IpAddr::V4(v4) => (u128::from(u32::from(v4)), false),
            IpAddr::V6(v6) => (u128::from(v6), true),
        }
    }

    pub fn count(&self) -> u64 {
        u64::try_from(self.size).unwrap_or(u64::MAX)
    }

    pub fn contains(&self, address: IpAddr) -> bool {
        let (number, v6) = Self::number(address);
        v6 == self.v6
            && number
                .checked_sub(self.first)
                .is_some_and(|offset| offset < self.size)
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        self.contains(other.at(0)) || other.contains(self.at(0))
    }

    fn at(&self, offset: u128) -> IpAddr {
        let number = self.first.saturating_add(offset);
        if self.v6 {
            IpAddr::V6(Ipv6Addr::from(number))
        } else {
            IpAddr::V4(Ipv4Addr::from(u32::try_from(number).unwrap_or(u32::MAX)))
        }
    }
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, bound: u128) -> u128 {
        let wide = (u128::from(self.next()) << 64) | u128::from(self.next());
        wide.checked_rem(bound).unwrap_or(0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    first: u32,
    last: u32,
}

impl Span {
    fn of(from: u32, to: u32) -> Result<Self, Refusal> {
        let (first, last) = (port_number(from)?, port_number(to)?);
        if first > last {
            return Err(malformed(
                "a span of ports whose first is not after its last",
            ));
        }
        Ok(Self { first, last })
    }

    fn count(self) -> u64 {
        u64::from(self.last - self.first) + 1
    }

    fn holds(self, port: u32) -> bool {
        (self.first..=self.last).contains(&port)
    }

    fn cut(self, to: Self) -> Option<Self> {
        let (first, last) = (self.first.max(to.first), self.last.min(to.last));
        (first <= last).then_some(Self { first, last })
    }
}

const EVERY_PORT: Span = Span {
    first: 1,
    last: LAST_PORT,
};

fn given_ports(range: &proto::RangeConfig) -> Result<Vec<Span>, Refusal> {
    if range.only.is_empty() {
        return Ok(vec![EVERY_PORT]);
    }
    range
        .only
        .iter()
        .map(|span| Span::of(span.from, span.to))
        .collect()
}

#[derive(Debug, Clone)]
enum Wanted {
    One(u32),
    Within(Vec<Span>),
}

fn port_number(port: u32) -> Result<u32, Refusal> {
    if (1..=LAST_PORT).contains(&port) {
        Ok(port)
    } else {
        Err(malformed("a port from 1 to 65535"))
    }
}

impl Wanted {
    fn of(port: Option<&model::PortOrRange>, range: &proto::RangeConfig) -> Result<Self, Refusal> {
        use model::port_or_range::PortOrRange;
        let given = given_ports(range)?;
        match port.and_then(|port| port.port_or_range.as_ref()) {
            None => Ok(Self::Within(given)),
            Some(PortOrRange::Port(port)) => {
                let port = port_number(*port)?;
                if !given.iter().any(|span| span.holds(port)) {
                    return Err(proto::PortNotGiven {
                        range: range.name.clone(),
                        port,
                    }
                    .into());
                }
                Ok(Self::One(port))
            }
            Some(PortOrRange::Ports(span)) => {
                let asked = Span::of(span.from, span.to)?;
                Ok(Self::Within(
                    given.iter().filter_map(|span| span.cut(asked)).collect(),
                ))
            }
        }
    }

    fn none(&self, range: &str, address: Option<String>, kept: bool) -> Refusal {
        match self {
            Self::One(port) if kept => proto::PortNotGiven {
                range: range.to_owned(),
                port: *port,
            }
            .into(),
            Self::One(port) => proto::PortTaken {
                port: *port,
                address,
            }
            .into(),
            Self::Within(..) => proto::NoFreePort { address }.into(),
        }
    }

    fn free(&self, open: impl Fn(u32) -> bool, random: &mut Random) -> Option<u32> {
        match self {
            Self::One(port) => open(*port).then_some(*port),
            Self::Within(spans) => {
                let count: u64 = spans.iter().map(|span| span.count()).sum();
                let start = u64::try_from(random.below(u128::from(count))).unwrap_or(0);
                (0..count)
                    .filter_map(|step| nth_port(spans, (start + step) % count))
                    .find(|port| open(*port))
            }
        }
    }
}

fn nth_port(spans: &[Span], mut index: u64) -> Option<u32> {
    for span in spans {
        if index < span.count() {
            return u32::try_from(index).ok().map(|offset| span.first + offset);
        }
        index -= span.count();
    }
    None
}

const DNS_PORT: u32 = 53;
const HOST_PORTS: [u32; 2] = [80, 443];

struct Shared {
    hosts: Vec<Block>,
    dns: Vec<IpAddr>,
    gateways: HashSet<(IpAddr, u32)>,
}

impl Shared {
    fn of(state: &proto::State, protocol: proto::Protocol) -> Self {
        Self {
            hosts: state
                .ranges
                .iter()
                .filter(|range| range.r#use() == proto::RangeUse::Hosts)
                .flat_map(|range| range.blocks.iter())
                .filter_map(|block| Block::parse(block))
                .collect(),
            dns: state
                .listeners
                .iter()
                .filter_map(|listener| listener.dns.as_ref())
                .filter_map(|dns| dns.address.parse().ok())
                .collect(),
            gateways: gateways(state, protocol).collect(),
        }
    }

    fn keeps(&self, address: IpAddr, port: u32) -> bool {
        let hosts = self.hosts.iter().any(|block| block.contains(address));
        let dns = self.dns.contains(&address);
        (hosts && HOST_PORTS.contains(&port))
            || (dns && port == DNS_PORT)
            || ((hosts || dns) && self.gateways.contains(&(address, port)))
    }
}

fn gateways(
    state: &proto::State,
    protocol: proto::Protocol,
) -> impl Iterator<Item = (IpAddr, u32)> + '_ {
    state
        .gateways
        .iter()
        .filter(move |_| protocol == proto::Protocol::Tcp)
        .filter_map(|kept| kept.gateway.as_ref())
        .filter_map(|gateway| Some((gateway.address.parse().ok()?, gateway.port)))
}

fn taken(state: &proto::State, protocol: proto::Protocol) -> HashSet<(IpAddr, u32)> {
    let ports = state
        .ports
        .iter()
        .filter(|port| port.protocol() == protocol)
        .filter_map(|port| Some((port.address.parse().ok()?, port.port)));
    ports.chain(gateways(state, protocol)).collect()
}

fn allocated(state: &proto::State, ask: &proto::Allocation) -> Result<(String, u32), Refusal> {
    let range = ask
        .range
        .as_ref()
        .ok_or_else(|| malformed("the range to allocate from"))?;
    if range.r#use() == proto::RangeUse::Hosts {
        return Err(proto::NotForPorts {
            range: range.name.clone(),
        }
        .into());
    }
    let blocks = range
        .blocks
        .iter()
        .map(|text| Block::parse(text).ok_or_else(|| malformed("the range's address blocks")))
        .collect::<Result<Vec<_>, _>>()?;
    let wanted = Wanted::of(ask.port.as_ref(), range)?;
    let taken = taken(state, ask.protocol());
    let shared = Shared::of(state, ask.protocol());
    let open = |address: IpAddr| {
        let (taken, shared) = (&taken, &shared);
        move |port: u32| !taken.contains(&(address, port)) && !shared.keeps(address, port)
    };
    let kept = |address: IpAddr| match &wanted {
        Wanted::One(port) => shared.keeps(address, *port),
        Wanted::Within(..) => false,
    };
    let mut random = Random(ask.seed);
    if let Some(text) = &ask.address {
        let not_in_range = || proto::NotInRange {
            address: text.clone(),
        };
        let address: IpAddr = text.parse().map_err(|_| not_in_range())?;
        if !blocks.iter().any(|block| block.contains(address)) {
            return Err(not_in_range().into());
        }
        return wanted
            .free(open(address), &mut random)
            .map(|port| (address.to_string(), port))
            .ok_or_else(|| wanted.none(&range.name, Some(address.to_string()), kept(address)));
    }
    let mut everywhere_kept = true;
    let total = blocks
        .iter()
        .fold(0u128, |sum, block| sum.saturating_add(block.size));
    let start = random.below(total);
    let mut offset = 0u128;
    while offset < total {
        let index = if offset < total - start {
            start + offset
        } else {
            offset - (total - start)
        };
        let address = nth(&blocks, index);
        if let Some(port) = wanted.free(open(address), &mut random) {
            return Ok((address.to_string(), port));
        }
        everywhere_kept &= kept(address);
        offset += 1;
    }
    Err(wanted.none(&range.name, None, everywhere_kept && total > 0))
}

fn nth(blocks: &[Block], mut index: u128) -> IpAddr {
    for block in blocks {
        if index < block.size {
            return block.at(index);
        }
        index -= block.size;
    }
    IpAddr::V4(Ipv4Addr::UNSPECIFIED)
}

fn holder(state: &proto::State, address: &str) -> String {
    state
        .ranges
        .iter()
        .flat_map(|range| range.held.iter())
        .find(|held| held.address == address)
        .map(|held| held.by.clone())
        .unwrap_or_default()
}

fn host_addresses(state: &proto::State) -> Vec<IpAddr> {
    state
        .ranges
        .iter()
        .filter(|range| range.r#use() == proto::RangeUse::Hosts)
        .flat_map(|range| range.held.iter())
        .filter_map(|held| held.address.parse().ok())
        .collect()
}

fn from_blocks(from: Option<model::AddressBlocks>) -> Result<Vec<String>, Refusal> {
    let blocks = from.map(|from| from.blocks).unwrap_or_default();
    if blocks.iter().any(|block| Block::parse(block).is_none()) {
        return Err(malformed("address blocks such as 203.0.113.0/28"));
    }
    Ok(blocks)
}

fn fresh(state: &State, id: &str) -> Result<(), Refusal> {
    fresh_id(state, id)?;
    let gateways = state
        .gateways
        .iter()
        .filter_map(|kept| kept.gateway.as_ref());
    let taken = state.ports.iter().any(|port| port.id == id)
        || gateways
            .clone()
            .any(|gateway| gateway.id == id || gateway.keys.iter().any(|key| key.id == id))
        || state.table::<Hosts>().get(&id.to_owned()).is_some()
        || state.table::<Zones>().get(&id.to_owned()).is_some()
        || state.table::<Certificates>().get(&id.to_owned()).is_some();
    if taken {
        return Err(malformed("a new id that nothing has"));
    }
    Ok(())
}

fn target(state: &proto::State, to: Option<&proto::Target>) -> Result<(), Refusal> {
    let Some(to) = to else { return Ok(()) };
    let at = machine_at(state, &to.machine)?;
    if !nets(state.machines[at].shape.as_ref()).any(|net| net.name == to.net) {
        return Err(model::NoSuchDevice {
            name: to.net.clone(),
        }
        .into());
    }
    port_number(to.port)?;
    Ok(())
}

fn port_at(state: &proto::State, id: &str) -> Result<usize, Refusal> {
    state
        .ports
        .iter()
        .position(|port| port.id == id)
        .ok_or_else(|| {
            proto::NoSuchPort {
                port: String::from(id),
            }
            .into()
        })
}

pub(super) fn allocate_port(state: &mut State, change: proto::AllocatePort) -> Applied {
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    fresh(state, &change.id)?;
    let ask = change
        .ask
        .ok_or_else(|| malformed("what is asked of the range"))?;
    target(state, change.to.as_ref())?;
    let from = from_blocks(change.from)?;
    let (address, port) = allocated(state, &ask)?;
    let mut public = proto::PublicPort {
        id: change.id,
        range: ask.range.map(|range| range.name).unwrap_or_default(),
        address,
        port,
        protocol: ask.protocol,
        to: change.to,
        from,
        made: change.made,
        ..Default::default()
    };
    described(&mut public, by);
    state.ports.push(public.clone());
    Ok(Answer::of(&public))
}

pub(super) fn update_port(state: &mut proto::State, change: proto::UpdatePort) -> Applied {
    let at = port_at(state, &change.port)?;
    update(&mut state.ports[at], change.described)
}

pub(super) fn point_port(state: &mut proto::State, change: proto::PointPort) -> Applied {
    let at = port_at(state, &change.port)?;
    target(state, change.to.as_ref())?;
    state.ports[at].to = change.to;
    Ok(Answer::of(&state.ports[at]))
}

pub(super) fn allow_port(state: &mut proto::State, change: proto::AllowPort) -> Applied {
    let at = port_at(state, &change.port)?;
    state.ports[at].from = from_blocks(change.from)?;
    Ok(Answer::of(&state.ports[at]))
}

pub(super) fn release_port(state: &mut proto::State, change: proto::ReleasePort) -> Applied {
    let at = port_at(state, &change.port)?;
    state.ports.remove(at);
    Ok(removed(change.port))
}

fn gateway_at(state: &proto::State, id: &str) -> Result<usize, Refusal> {
    state
        .gateways
        .iter()
        .position(|kept| {
            kept.gateway
                .as_ref()
                .is_some_and(|gateway| gateway.id == id)
        })
        .ok_or_else(|| {
            proto::NoSuchGateway {
                gateway: String::from(id),
            }
            .into()
        })
}

fn gateway_mut(state: &mut proto::State, at: usize) -> &mut proto::Gateway {
    state.gateways[at].gateway.get_or_insert_default()
}

fn gateway_answer(state: &proto::State, at: usize) -> Answer {
    Answer::of(
        state.gateways[at]
            .gateway
            .as_ref()
            .unwrap_or(&proto::Gateway::default()),
    )
}

fn landing(state: &proto::State, to: Option<&String>) -> Result<(), Refusal> {
    let Some(to) = to else { return Ok(()) };
    let at = machine_at(state, to)?;
    inside_of(state, at)
}

fn ssh_key(key: proto::NewSshKey) -> Result<proto::SshKey, Refusal> {
    given(&key.key, "the public key")?;
    given(&key.fingerprint, "the key's fingerprint")?;
    let by = key.described.unwrap_or_default();
    within_limits(&by)?;
    let mut kept = proto::SshKey {
        id: key.id,
        key: key.key,
        fingerprint: key.fingerprint,
        users: key.users,
        made: key.made,
        ..Default::default()
    };
    described(&mut kept, by);
    Ok(kept)
}

pub(super) fn create_gateway(state: &mut State, change: proto::CreateGateway) -> Applied {
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    fresh(state, &change.id)?;
    let mut ask = change
        .ask
        .ok_or_else(|| malformed("what is asked of the range"))?;
    ask.set_protocol(proto::Protocol::Tcp);
    let host_key = change
        .host_key
        .ok_or_else(|| malformed("the gateway's host key"))?;
    if change.sealed_host_key.is_empty() {
        return Err(malformed("the private half of the host key, sealed"));
    }
    landing(state, change.to.as_ref())?;
    let from = from_blocks(change.from)?;
    let mut keys: Vec<proto::SshKey> = Vec::with_capacity(change.keys.len());
    for key in change.keys {
        fresh(state, &key.id)?;
        let key = ssh_key(key)?;
        if !keys
            .iter()
            .any(|kept| kept.fingerprint == key.fingerprint || kept.id == key.id)
        {
            keys.push(key);
        }
    }
    let (address, port) = allocated(state, &ask)?;
    let mut gateway = proto::Gateway {
        id: change.id,
        range: ask.range.map(|range| range.name).unwrap_or_default(),
        held: holder(state, &address),
        address,
        port,
        to: change.to,
        from,
        host_key: Some(host_key),
        keys,
        made: change.made,
        ..Default::default()
    };
    described(&mut gateway, by);
    state.gateways.push(proto::KeptGateway {
        gateway: Some(gateway.clone()),
        host_key: change.sealed_host_key,
    });
    Ok(Answer::of(&gateway))
}

pub(super) fn update_gateway(state: &mut proto::State, change: proto::UpdateGateway) -> Applied {
    let at = gateway_at(state, &change.gateway)?;
    update(gateway_mut(state, at), change.described)
}

pub(super) fn point_gateway(state: &mut proto::State, change: proto::PointGateway) -> Applied {
    let at = gateway_at(state, &change.gateway)?;
    landing(state, change.to.as_ref())?;
    gateway_mut(state, at).to = change.to;
    Ok(gateway_answer(state, at))
}

pub(super) fn allow_gateway(state: &mut proto::State, change: proto::AllowGateway) -> Applied {
    let at = gateway_at(state, &change.gateway)?;
    gateway_mut(state, at).from = from_blocks(change.from)?;
    Ok(gateway_answer(state, at))
}

pub(super) fn authorize(state: &mut State, change: proto::AuthorizeSshKey) -> Applied {
    let at = gateway_at(state, &change.gateway)?;
    let key = change
        .key
        .ok_or_else(|| malformed("the key to authorize"))?;
    fresh(state, &key.id)?;
    let key = ssh_key(key)?;
    let gateway = gateway_mut(state, at);
    if let Some(twice) = gateway
        .keys
        .iter()
        .find(|kept| kept.fingerprint == key.fingerprint)
    {
        return Err(proto::KeyTwice {
            key: twice.id.clone(),
        }
        .into());
    }
    gateway.keys.push(key.clone());
    Ok(Answer::of(&key))
}

pub(super) fn revoke(state: &mut proto::State, change: proto::RevokeSshKey) -> Applied {
    let at = gateway_at(state, &change.gateway)?;
    let gateway = gateway_mut(state, at);
    let key = gateway
        .keys
        .iter()
        .position(|key| key.id == change.key)
        .ok_or_else(|| proto::NoSuchSshKey {
            key: change.key.clone(),
        })?;
    gateway.keys.remove(key);
    Ok(Answer::of(&proto::Revoked {
        revoked: change.key,
    }))
}

pub(super) fn remove_gateway(state: &mut proto::State, change: proto::RemoveGateway) -> Applied {
    let at = gateway_at(state, &change.gateway)?;
    state.gateways.remove(at);
    Ok(removed(change.gateway))
}

pub fn dns_name(text: &str) -> String {
    text.trim_end_matches('.').to_lowercase()
}

pub fn under(name: &str, domain: &str) -> bool {
    name == domain
        || name
            .strip_suffix(domain)
            .is_some_and(|rest| rest.ends_with('.'))
}

pub fn covers(certificate: &str, name: &str) -> bool {
    if certificate == name {
        return true;
    }
    let Some(parent) = certificate.strip_prefix("*.") else {
        return false;
    };
    name.split_once('.')
        .is_some_and(|(label, rest)| rest == parent && !label.is_empty() && label != "*")
}

fn host_name(text: &str) -> Result<String, Refusal> {
    let name = dns_name(text);
    let bare = name.strip_prefix("*.").unwrap_or(&name);
    if bare.is_empty() || bare.contains('*') || bare.split('.').any(str::is_empty) {
        return Err(malformed("a name in DNS, or a wildcard one level deep"));
    }
    Ok(name)
}

fn zone_at<'a>(state: &'a State, id: &str) -> Result<&'a proto::Zone, Refusal> {
    state
        .table::<Zones>()
        .get(&id.to_owned())
        .ok_or_else(|| no_such_zone(id))
}

fn no_such_zone(id: &str) -> Refusal {
    proto::NoSuchZone {
        zone: String::from(id),
    }
    .into()
}

fn zone_of<'a>(state: &'a State, name: &str) -> Option<&'a proto::Zone> {
    state
        .table::<Zones>()
        .in_order()
        .find(|zone| under(name, &zone.domain))
}

/// Changes each zone as `rewrite` says, where it stands.
fn rewrite_zones(state: &mut State, mut rewrite: impl FnMut(&mut proto::Zone)) {
    let ids: Vec<String> = state
        .table::<Zones>()
        .in_order()
        .map(|zone| zone.id.clone())
        .collect();
    for id in ids {
        change_zone(state, &id, &mut rewrite);
    }
}

/// Changes the zone of `id` where it stands; `None` when there is none.
fn change_zone<T>(
    state: &mut State,
    id: &str,
    change: impl FnOnce(&mut proto::Zone) -> T,
) -> Option<T> {
    let Ok(made) = state.update::<Zones, _>(&id.to_owned(), change)?;
    Some(made)
}

/// Changes the host of `id` where it stands; `None` when there is none.
/// The hostname stays the one it was, so the unique index of hostnames
/// cannot refuse it.
fn change_host<T>(
    state: &mut State,
    id: &str,
    change: impl FnOnce(&mut proto::Host) -> T,
) -> Option<T> {
    match state.update::<Hosts, _>(&id.to_owned(), change)? {
        Ok(made) => Some(made),
        Err(clash) => {
            tracing::error!(
                index = clash.index,
                holder = clash.holder,
                "a host changed where it stands was refused under its own hostname"
            );
            None
        }
    }
}

/// Changes the certificate of `id` where it stands; `None` when there is
/// none.
fn change_certificate<T>(
    state: &mut State,
    id: &str,
    change: impl FnOnce(&mut proto::KeptCertificate) -> T,
) -> Option<T> {
    let Ok(made) = state.update::<Certificates, _>(&id.to_owned(), change)?;
    Some(made)
}

pub(super) fn create_zone(state: &mut State, change: proto::CreateZone) -> Applied {
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    fresh(state, &change.id)?;
    let domain = host_name(&change.domain)?;
    if domain.starts_with("*.") {
        return Err(malformed("a name in DNS without a wildcard"));
    }
    if let Some(other) = state
        .table::<Zones>()
        .in_order()
        .find(|zone| under(&domain, &zone.domain) || under(&zone.domain, &domain))
    {
        return Err(proto::ZoneTaken {
            zone: other.id.clone(),
        }
        .into());
    }
    let mut zone = proto::Zone {
        id: change.id,
        domain,
        made: change.made,
        ..Default::default()
    };
    described(&mut zone, by);
    let id = zone.id.clone();
    let domain = zone.domain.clone();
    let Ok(_) = state.put::<Zones>(zone);
    let owned: Vec<String> = state
        .table::<Hosts>()
        .in_order()
        .filter(|host| {
            matches!(host.dns, None | Some(Dns::Owner(_))) && under(&host.hostname, &domain)
        })
        .map(|host| host.id.clone())
        .collect();
    for host in owned {
        change_host(state, &host, |host| {
            host.dns = Some(Dns::Cluster(proto::host::ByCluster { zone: id.clone() }));
        });
    }
    refresh_name_servers(state, &[]);
    refresh_hosts(state);
    Ok(Answer::of(zone_at(state, &id)?))
}

fn listener_names(state: &proto::State) -> Vec<String> {
    let mut names: Vec<String> = state
        .listeners
        .iter()
        .filter_map(|listener| listener.dns.as_ref())
        .map(|dns| dns_name(&dns.name))
        .filter(|name| !name.is_empty())
        .collect();
    names.sort();
    names.dedup();
    names
}

fn listener_record(record: &proto::DnsRecord, name: &str) -> bool {
    record.name == name
        && matches!(
            record.kind(),
            proto::RecordKind::A | proto::RecordKind::Aaaa
        )
}

pub(super) fn refresh_name_servers(state: &mut State, before: &[proto::Listener]) {
    let names = listener_names(state);
    for old in before.iter().filter_map(|listener| listener.dns.as_ref()) {
        let name = dns_name(&old.name);
        rewrite_zones(state, |zone| {
            zone.records
                .retain(|record| !listener_record(record, &name) || record.by() != By::Cluster);
        });
    }
    for name in &names {
        let addresses: Vec<IpAddr> = state
            .listeners
            .iter()
            .filter_map(|listener| listener.dns.as_ref())
            .filter(|dns| dns_name(&dns.name) == *name)
            .filter_map(|dns| dns.address.parse().ok())
            .collect();
        let Some(zone) = zone_of(state, name).map(|zone| zone.id.clone()) else {
            continue;
        };
        if addresses.is_empty() {
            continue;
        }
        change_zone(state, &zone, |zone| {
            zone.records.retain(|record| !listener_record(record, name));
            zone.records.extend(address_records(name, &addresses));
        });
    }
    rewrite_zones(state, |zone| zone.name_servers.clone_from(&names));
}

pub(super) fn zone_delegated(state: &mut State, change: proto::ZoneDelegated) -> Applied {
    zone_at(state, &change.zone)?;
    change_zone(state, &change.zone, |zone| {
        zone.delegated = change.delegated
    });
    refresh_hosts(state);
    Ok(Answer::of(zone_at(state, &change.zone)?))
}

fn refresh_own_names(state: &mut State, before: &[proto::OwnName]) {
    let addresses = host_addresses(state);
    for old in before {
        rewrite_zones(state, |zone| {
            zone.records.retain(|record| {
                record.name != old.hostname
                    || record.by() != By::Cluster
                    || !matches!(
                        record.kind(),
                        proto::RecordKind::A | proto::RecordKind::Aaaa
                    )
            });
        });
    }
    let names: Vec<String> = state
        .own_names
        .iter()
        .map(|own| own.hostname.clone())
        .collect();
    for name in names {
        let Some(zone) = zone_of(state, &name).map(|zone| zone.id.clone()) else {
            continue;
        };
        let records = address_records(&name, &addresses);
        change_zone(state, &zone, |zone| {
            zone.records.retain(|record| {
                record.name != name || !records.iter().any(|ours| ours.kind == record.kind)
            });
            zone.records.extend(records);
        });
    }
}

pub(super) fn set_own_names(state: &mut State, change: proto::SetOwnNames) -> Applied {
    let mut names = Vec::with_capacity(change.names.len());
    let mut new: Vec<proto::KeptCertificate> = Vec::new();
    for named in change.names {
        let (Some(mut name), Some(issuer)) = (named.name, named.issuer) else {
            return Err(malformed("each own name and the issuer chosen for it"));
        };
        name.hostname = host_name(&name.hostname)?;
        if name.hostname.starts_with("*.") {
            return Err(malformed("an own name without a wildcard"));
        }
        if names
            .iter()
            .any(|known: &proto::OwnName| known.hostname == name.hostname)
            || state.table::<Hosts>().named(&name.hostname).is_some()
        {
            return Err(proto::HostNameTaken {
                hostname: name.hostname,
            }
            .into());
        }
        from_blocks(Some(model::AddressBlocks {
            blocks: name.from.clone(),
        }))?;
        match state
            .table::<Certificates>()
            .get(&name.certificate)
            .and_then(|kept| kept.certificate.as_ref())
        {
            Some(known) if known.hostnames == [name.hostname.clone()] => {}
            Some(_) => return Err(malformed("a certificate of the own name's alone")),
            None => {
                fresh(state, &name.certificate)?;
                let hostnames = vec![name.hostname.clone()];
                provable(state, &hostnames, &issuer)?;
                new.push(proto::KeptCertificate {
                    certificate: Some(pending(
                        name.certificate.clone(),
                        change.made,
                        hostnames,
                        &issuer,
                    )),
                    ..Default::default()
                });
            }
        }
        names.push(name);
    }
    let before = std::mem::replace(&mut state.own_names, names);
    for kept in new {
        let Ok(_) = state.put::<Certificates>(kept);
    }
    let kept: Vec<String> = state
        .own_names
        .iter()
        .map(|own| own.certificate.clone())
        .collect();
    let dropped: Vec<String> = before
        .iter()
        .map(|own| own.certificate.clone())
        .filter(|certificate| !kept.contains(certificate))
        .filter(|certificate| {
            !state
                .table::<Hosts>()
                .in_order()
                .any(|host| host.certificate.as_deref() == Some(certificate.as_str()))
        })
        .collect();
    for certificate in &dropped {
        state.delete::<Certificates>(certificate);
    }
    refresh_own_names(state, &before);
    Ok(Answer::of(&proto::Noted {}))
}

pub(super) fn update_zone(state: &mut State, change: proto::UpdateZone) -> Applied {
    zone_at(state, &change.zone)?;
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    change_zone(state, &change.zone, |zone| update(zone, Some(by)))
        .unwrap_or_else(|| Err(no_such_zone(&change.zone)))
}

fn by_cluster(zone: &proto::Zone, name: &str, kind: proto::RecordKind) -> bool {
    zone.records
        .iter()
        .any(|record| record.name == name && record.kind() == kind && record.by() == By::Cluster)
}

fn record_name(zone: &proto::Zone, text: &str) -> Result<String, Refusal> {
    let name = dns_name(text);
    if !under(&name, &zone.domain) {
        return Err(proto::NotInZone {
            name,
            zone: zone.id.clone(),
        }
        .into());
    }
    Ok(name)
}

pub(super) fn set_record(state: &mut State, change: proto::SetRecord) -> Applied {
    let zone = zone_at(state, &change.zone)?;
    let kind = change.kind();
    let name = record_name(zone, &change.name)?;
    if by_cluster(zone, &name, kind) {
        return Err(proto::MadeByCluster {
            name,
            kind: kind as i32,
        }
        .into());
    }
    if change.values.is_empty() {
        return Err(malformed("the record's values"));
    }
    change_zone(state, &change.zone, |zone| {
        zone.records
            .retain(|record| record.name != name || record.kind() != kind);
        zone.records.push(proto::DnsRecord {
            name,
            kind: kind as i32,
            values: change.values,
            ttl: change.ttl,
            by: By::Caller as i32,
        });
        Answer::of(&*zone)
    })
    .ok_or_else(|| no_such_zone(&change.zone))
}

pub(super) fn unset_record(state: &mut State, change: proto::UnsetRecord) -> Applied {
    let zone = zone_at(state, &change.zone)?;
    let kind = change.kind();
    let name = record_name(zone, &change.name)?;
    if by_cluster(zone, &name, kind) {
        return Err(proto::MadeByCluster {
            name,
            kind: kind as i32,
        }
        .into());
    }
    if !zone
        .records
        .iter()
        .any(|record| record.name == name && record.kind() == kind)
    {
        return Err(proto::NoSuchRecord {
            name,
            kind: kind as i32,
        }
        .into());
    }
    change_zone(state, &change.zone, |zone| {
        zone.records
            .retain(|record| record.name != name || record.kind() != kind);
        Answer::of(&*zone)
    })
    .ok_or_else(|| no_such_zone(&change.zone))
}

pub(super) fn remove_zone(state: &mut State, change: proto::RemoveZone) -> Applied {
    let domain = zone_at(state, &change.zone)?.domain.clone();
    let hosts = state
        .table::<Hosts>()
        .in_order()
        .any(|host| matches!(&host.dns, Some(Dns::Cluster(by)) if by.zone == change.zone));
    let issued = certificates(state)
        .filter(|certificate| matches!(certificate.source, Some(Source::Issuer(_))))
        .any(|certificate| {
            certificate
                .hostnames
                .iter()
                .any(|name| under(name, &domain))
        });
    if hosts || issued {
        return Err(proto::ZoneInUse { zone: change.zone }.into());
    }
    state.delete::<Zones>(&change.zone);
    Ok(removed(change.zone))
}

fn certificates(state: &State) -> impl Iterator<Item = &proto::Certificate> {
    state
        .table::<Certificates>()
        .in_order()
        .filter_map(|kept| kept.certificate.as_ref())
}

pub(super) fn certificate_issued(state: &mut State, issued: proto::CertificateIssued) -> Applied {
    certificate_at(state, &issued.certificate)?;
    if issued.chain.is_empty() || issued.key.is_empty() {
        return Err(malformed("the issued chain and its sealed key"));
    }
    change_certificate(state, &issued.certificate, |kept| {
        kept.chain = issued.chain;
        kept.key = issued.key;
        kept.renewing = false;
        kept.ordered = None;
        let certificate = kept.certificate.get_or_insert_with(Default::default);
        certificate.set_state(proto::certificate::State::Issued);
        certificate.why = None;
        certificate.expires = issued.expires;
        Answer::of(&*certificate)
    })
    .ok_or_else(|| no_such_certificate(&issued.certificate))
}

pub(super) fn certificate_failed(state: &mut State, failed: proto::CertificateFailed) -> Applied {
    certificate_at(state, &failed.certificate)?;
    change_certificate(state, &failed.certificate, |kept| {
        kept.renewing = false;
        let certificate = kept.certificate.get_or_insert_with(Default::default);
        if certificate.state() != proto::certificate::State::Issued {
            certificate.set_state(proto::certificate::State::Failed);
        }
        certificate.why = Some(failed.why);
        Answer::of(&*certificate)
    })
    .ok_or_else(|| no_such_certificate(&failed.certificate))
}

pub(super) fn certificate_ordered(
    state: &mut State,
    ordered: proto::CertificateOrdered,
) -> Applied {
    certificate_at(state, &ordered.certificate)?;
    change_certificate(state, &ordered.certificate, |kept| {
        kept.ordered = match ordered.url.is_empty() {
            true => None,
            false => Some(proto::Ordered {
                url: ordered.url,
                key: ordered.key,
                at: ordered.at,
            }),
        };
        Answer::of(&*kept.certificate.get_or_insert_with(Default::default))
    })
    .ok_or_else(|| no_such_certificate(&ordered.certificate))
}

fn certificate_at<'a>(state: &'a State, id: &str) -> Result<&'a proto::KeptCertificate, Refusal> {
    state
        .table::<Certificates>()
        .get(&id.to_owned())
        .ok_or_else(|| no_such_certificate(id))
}

fn no_such_certificate(id: &str) -> Refusal {
    proto::NoSuchCertificate {
        certificate: String::from(id),
    }
    .into()
}

fn certificate_answer(state: &State, id: &str) -> Answer {
    Answer::of(
        state
            .table::<Certificates>()
            .get(&id.to_owned())
            .and_then(|kept| kept.certificate.as_ref())
            .unwrap_or(&proto::Certificate::default()),
    )
}

fn provable(state: &State, names: &[String], issuer: &proto::IssuerChosen) -> Result<(), Refusal> {
    for name in names {
        match issuer.proof() {
            proto::Proof::Signed => {}
            proto::Proof::Http01 => {
                if name.starts_with("*.") {
                    return Err(proto::CannotProveWildcard {
                        hostname: name.clone(),
                    }
                    .into());
                }
            }
            proto::Proof::Dns01 => {
                if zone_of(state, name).is_none() {
                    return Err(proto::OutsideZones {
                        hostname: name.clone(),
                    }
                    .into());
                }
            }
            proto::Proof::Either => {}
        }
    }
    if issuer.proof() == proto::Proof::Either
        && names.iter().any(|name| name.starts_with("*."))
        && let Some(outside) = names.iter().find(|name| zone_of(state, name).is_none())
    {
        return Err(proto::OutsideZones {
            hostname: outside.clone(),
        }
        .into());
    }
    Ok(())
}

fn pending(
    id: String,
    made: Option<prost_types::Timestamp>,
    hostnames: Vec<String>,
    issuer: &proto::IssuerChosen,
) -> proto::Certificate {
    proto::Certificate {
        id,
        hostnames,
        source: Some(Source::Issuer(FromIssuer {
            issuer: issuer.name.clone(),
        })),
        state: proto::certificate::State::Pending as i32,
        made,
        ..Default::default()
    }
}

enum Shown {
    Nothing,
    Existing(String),
    IssuedAlone(Box<proto::Certificate>),
}

impl Shown {
    fn id(&self) -> Option<String> {
        match self {
            Self::Nothing => None,
            Self::Existing(id) => Some(id.clone()),
            Self::IssuedAlone(certificate) => Some(certificate.id.clone()),
        }
    }
}

fn shown(
    state: &State,
    host: &str,
    hostname: &str,
    mode: proto::Mode,
    choice: Option<Choice>,
) -> Result<Shown, Refusal> {
    match (mode, choice) {
        (proto::Mode::Pass, None) => Ok(Shown::Nothing),
        (proto::Mode::Pass, Some(_)) => Err(proto::Unneeded {
            host: Some(String::from(host)),
        }
        .into()),
        (_, None) => Err(malformed("a certificate or an issuer")),
        (_, Some(Choice::Certificate(id))) => {
            let names = certificate_at(state, &id)?
                .certificate
                .as_ref()
                .map(|certificate| certificate.hostnames.as_slice())
                .unwrap_or_default();
            if !names.iter().any(|name| covers(name, hostname)) {
                return Err(proto::NotCovered {
                    certificate: id,
                    hostname: String::from(hostname),
                }
                .into());
            }
            Ok(Shown::Existing(id))
        }
        (_, Some(Choice::Issued(issued))) => {
            let issuer = issued
                .issuer
                .ok_or_else(|| malformed("the issuer chosen"))?;
            fresh(state, &issued.id)?;
            let names = vec![String::from(hostname)];
            provable(state, &names, &issuer)?;
            Ok(Shown::IssuedAlone(Box::new(pending(
                issued.id,
                issued.made,
                names,
                &issuer,
            ))))
        }
    }
}

fn keep_shown(state: &mut State, host: &str, shown: Shown) {
    if let Shown::IssuedAlone(certificate) = shown {
        let Ok(_) = state.put::<Certificates>(proto::KeptCertificate {
            certificate: Some(*certificate),
            alone: Some(String::from(host)),
            ..Default::default()
        });
    }
}

pub(super) fn settle_hosts(state: &mut State) {
    let issued: HashSet<String> = certificates(state)
        .filter(|certificate| certificate.state() == proto::certificate::State::Issued)
        .map(|certificate| certificate.id.clone())
        .collect();
    let handed: HashSet<String> = state
        .table::<Zones>()
        .in_order()
        .filter(|zone| zone.delegated)
        .map(|zone| zone.id.clone())
        .collect();
    let ids: Vec<String> = state
        .table::<Hosts>()
        .in_order()
        .map(|host| host.id.clone())
        .collect();
    for id in ids {
        change_host(state, &id, |host| {
            if let Some(proto::host::Dns::Cluster(by)) = &host.dns {
                host.resolves = handed.contains(&by.zone);
            }
            let shown = host.mode() == proto::Mode::Pass
                || host
                    .certificate
                    .as_ref()
                    .is_some_and(|certificate| issued.contains(certificate));
            host.ready = host.resolves && shown;
        });
    }
}

#[cfg(test)]
mod resolves_tests;

#[cfg(test)]
mod either_tests;

#[cfg(test)]
mod host_removed_tests;
#[cfg(test)]
mod ordered_tests;

#[cfg(test)]
mod zone_later_tests;

#[cfg(test)]
mod refresh_tests;

pub(super) fn host_resolved(state: &mut State, change: proto::HostResolved) -> Applied {
    host_at(state, &change.host)?;
    change_host(state, &change.host, |host| host.resolves = change.resolves);
    settle_hosts(state);
    Ok(Answer::of(host_at(state, &change.host)?))
}

/// Whether the ingress node may wake `change.machine` for `change.host`: the
/// host wakes and points at that machine, and the machine is hibernated and
/// not waking already. Anything else is refused, so that a node can wake
/// nothing a host does not name.
pub(super) fn wakes_for(state: &State, change: &proto::WakeForHost) -> Result<(), Refusal> {
    let host = host_at(state, &change.host)?;
    let points = host.wakes
        && host
            .to
            .as_ref()
            .is_some_and(|to| to.machine == change.machine);
    if !points {
        return Err(proto::HostDoesNotWake {
            host: change.host.clone(),
            machine: change.machine.clone(),
        }
        .into());
    }
    let machine = &state.machines[super::machine_at(state, &change.machine)?];
    if machine.phase() != super::Phase::Hibernated || machine.wanted() != super::Phase::Hibernated {
        return Err(proto::NotHibernated {
            machine: change.machine.clone(),
        }
        .into());
    }
    Ok(())
}

fn host_at<'a>(state: &'a State, id: &str) -> Result<&'a proto::Host, Refusal> {
    state
        .table::<Hosts>()
        .get(&id.to_owned())
        .ok_or_else(|| no_such_host(id))
}

fn no_such_host(id: &str) -> Refusal {
    proto::NoSuchHost {
        host: String::from(id),
    }
    .into()
}

/// Where a host goes: a machine and a port; or, under the second rules,
/// nowhere, and it answers as for a machine that does not answer.
fn host_target(state: &proto::State, to: Option<&proto::HostTarget>) -> Result<(), Refusal> {
    if to.is_none() && crate::rules::second(state) {
        return Ok(());
    }
    let to = to.ok_or_else(|| malformed("where the host goes"))?;
    machine_at(state, &to.machine)?;
    port_number(to.port)?;
    Ok(())
}

fn address_records(name: &str, addresses: &[IpAddr]) -> Vec<proto::DnsRecord> {
    let record = |kind: proto::RecordKind, values: Vec<String>| proto::DnsRecord {
        name: String::from(name),
        kind: kind as i32,
        values,
        ttl: HOST_RECORD_TTL,
        by: By::Cluster as i32,
    };
    let (v4, v6): (Vec<IpAddr>, Vec<IpAddr>) =
        addresses.iter().partition(|address| address.is_ipv4());
    [(proto::RecordKind::A, v4), (proto::RecordKind::Aaaa, v6)]
        .into_iter()
        .filter(|(_, addresses)| !addresses.is_empty())
        .map(|(kind, addresses)| record(kind, addresses.iter().map(ToString::to_string).collect()))
        .collect()
}

/// Writes each zone's records of its hosts again, and each other host's
/// addresses: a zone once, its hosts' records taken out and put last in the
/// hosts' order, which is what taking out and putting them host by host
/// leaves, hostnames being unique.
pub(super) fn refresh_hosts(state: &mut State) {
    refresh_own_names(state, &[]);
    let addresses = host_addresses(state);
    let mut zones: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut owned: Vec<String> = Vec::new();
    for host in state.table::<Hosts>().in_order() {
        match &host.dns {
            Some(Dns::Cluster(by)) => zones
                .entry(by.zone.clone())
                .or_default()
                .push(host.hostname.clone()),
            _ => owned.push(host.id.clone()),
        }
    }
    for (zone, hostnames) in zones {
        let names: HashSet<&str> = hostnames.iter().map(String::as_str).collect();
        change_zone(state, &zone, |zone| {
            zone.records.retain(|record| {
                !names.contains(record.name.as_str()) || record.by() != By::Cluster
            });
            zone.records.extend(
                hostnames
                    .iter()
                    .flat_map(|hostname| address_records(hostname, &addresses)),
            );
        });
    }
    for id in owned {
        change_host(state, &id, |host| {
            host.dns = Some(Dns::Owner(proto::host::ByOwner {
                addresses: addresses.iter().map(ToString::to_string).collect(),
            }));
        });
    }
}

pub(super) fn create_host(state: &mut State, change: proto::CreateHost) -> Applied {
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    fresh(state, &change.id)?;
    let hostname = host_name(&change.hostname)?;
    if state.table::<Hosts>().named(&hostname).is_some()
        || state.own_names.iter().any(|own| own.hostname == hostname)
    {
        return Err(proto::HostNameTaken { hostname }.into());
    }
    host_target(state, change.to.as_ref())?;
    let mode = proto::Mode::try_from(change.mode).unwrap_or(proto::Mode::Http);
    let from = from_blocks(change.from)?;
    let shown = shown(
        state,
        &change.id,
        &hostname,
        mode,
        change
            .certificate
            .and_then(|certificate| certificate.choice),
    )?;
    let addresses = host_addresses(state);
    let dns = match zone_of(state, &hostname).map(|zone| zone.id.clone()) {
        Some(zone) => {
            let records = address_records(&hostname, &addresses);
            change_zone(state, &zone, |held| {
                held.records.retain(|record| {
                    record.name != hostname || !records.iter().any(|ours| ours.kind == record.kind)
                });
                held.records.extend(records);
            })
            .ok_or_else(|| no_such_zone(&zone))?;
            Dns::Cluster(proto::host::ByCluster { zone })
        }
        None => Dns::Owner(proto::host::ByOwner {
            addresses: addresses.iter().map(ToString::to_string).collect(),
        }),
    };
    let mut host = proto::Host {
        id: change.id,
        hostname,
        mode: mode as i32,
        to: change.to,
        certificate: shown.id(),
        from,
        proxy_protocol: change.proxy_protocol,
        dns: Some(dns),
        made: change.made,
        wakes: change.wakes.unwrap_or(false),
        ..Default::default()
    };
    described(&mut host, by);
    let id = host.id.clone();
    let hostname = host.hostname.clone();
    state
        .put::<Hosts>(host)
        .map_err(|_| proto::HostNameTaken { hostname })?;
    keep_shown(state, &id, shown);
    settle_hosts(state);
    Ok(Answer::of(host_at(state, &id)?))
}

pub(super) fn update_host(state: &mut State, change: proto::UpdateHost) -> Applied {
    host_at(state, &change.host)?;
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    change_host(state, &change.host, |host| update(host, Some(by)))
        .unwrap_or_else(|| Err(no_such_host(&change.host)))
}

pub(super) fn point_host(state: &mut State, change: proto::PointHost) -> Applied {
    host_at(state, &change.host)?;
    host_target(state, change.to.as_ref())?;
    change_host(state, &change.host, |host| {
        host.to = change.to;
        Answer::of(&*host)
    })
    .ok_or_else(|| no_such_host(&change.host))
}

fn drop_alone(state: &mut State, host: &str, keep: Option<&str>) {
    let dropped: Vec<String> = state
        .table::<Certificates>()
        .on::<CertificateByAlone>(&host.to_owned())
        .filter_map(|kept| kept.certificate.as_ref())
        .map(|certificate| certificate.id.clone())
        .filter(|id| Some(id.as_str()) != keep)
        .collect();
    for id in &dropped {
        state.delete::<Certificates>(id);
    }
}

pub(super) fn certify_host(state: &mut State, change: proto::CertifyHost) -> Applied {
    let host = host_at(state, &change.host)?;
    let shown = shown(
        state,
        &host.id,
        &host.hostname,
        host.mode(),
        change
            .certificate
            .and_then(|certificate| certificate.choice),
    )?;
    let id = shown.id();
    drop_alone(state, &change.host, id.as_deref());
    keep_shown(state, &change.host, shown);
    change_host(state, &change.host, |host| {
        host.certificate = id;
        Answer::of(&*host)
    })
    .ok_or_else(|| no_such_host(&change.host))
}

pub(super) fn allow_host(state: &mut State, change: proto::AllowHost) -> Applied {
    host_at(state, &change.host)?;
    let from = from_blocks(change.from)?;
    change_host(state, &change.host, |host| {
        host.from = from;
        Answer::of(&*host)
    })
    .ok_or_else(|| no_such_host(&change.host))
}

pub(super) fn proxy_host(state: &mut State, change: proto::ProxyHost) -> Applied {
    host_at(state, &change.host)?;
    change_host(state, &change.host, |host| {
        host.proxy_protocol = Some(change.on);
        Answer::of(&*host)
    })
    .ok_or_else(|| no_such_host(&change.host))
}

pub(super) fn remove_host(state: &mut State, change: proto::RemoveHost) -> Applied {
    let host = host_at(state, &change.host)?.clone();
    state.delete::<Hosts>(&change.host);
    if let Some(Dns::Cluster(by)) = &host.dns {
        change_zone(state, &by.zone, |zone| {
            zone.records
                .retain(|record| record.name != host.hostname || record.by() != By::Cluster);
        });
    }
    drop_alone(state, &change.host, None);
    Ok(removed(change.host))
}

pub(super) fn given_certificate(state: &mut State, change: proto::GivenCertificate) -> Applied {
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    fresh(state, &change.id)?;
    let certificate = change
        .certificate
        .ok_or_else(|| malformed("the secret with the certificate"))?;
    let key = change
        .key
        .ok_or_else(|| malformed("the secret with the key"))?;
    secret_exists(state, &certificate)?;
    secret_exists(state, &key)?;
    let hostnames = change
        .hostnames
        .iter()
        .map(|name| host_name(name))
        .collect::<Result<Vec<_>, _>>()?;
    if hostnames.is_empty() {
        return Err(proto::NotACertificate {
            certificate: Some(certificate),
            key: Some(key),
        }
        .into());
    }
    let mut kept = proto::Certificate {
        id: change.id,
        hostnames,
        source: Some(Source::Secrets(FromSecrets {
            certificate: Some(certificate),
            key: Some(key),
        })),
        state: proto::certificate::State::Issued as i32,
        expires: change.expires,
        made: change.made,
        ..Default::default()
    };
    described(&mut kept, by);
    let Ok(_) = state.put::<Certificates>(proto::KeptCertificate {
        certificate: Some(kept.clone()),
        ..Default::default()
    });
    Ok(Answer::of(&kept))
}

pub(super) fn issue_certificate(state: &mut State, change: proto::IssueCertificate) -> Applied {
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    fresh(state, &change.id)?;
    let issuer = change
        .issuer
        .ok_or_else(|| malformed("the issuer chosen"))?;
    let mut hostnames = Vec::with_capacity(change.hostnames.len());
    for name in &change.hostnames {
        let name = host_name(name)?;
        if !hostnames.contains(&name) {
            hostnames.push(name);
        }
    }
    if hostnames.is_empty() {
        return Err(malformed("the names the certificate is for"));
    }
    provable(state, &hostnames, &issuer)?;
    let mut certificate = pending(change.id, change.made, hostnames, &issuer);
    described(&mut certificate, by);
    let Ok(_) = state.put::<Certificates>(proto::KeptCertificate {
        certificate: Some(certificate.clone()),
        ..Default::default()
    });
    Ok(Answer::of(&certificate))
}

pub(super) fn update_certificate(state: &mut State, change: proto::UpdateCertificate) -> Applied {
    certificate_at(state, &change.certificate)?;
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    change_certificate(state, &change.certificate, |kept| {
        update(kept.certificate.get_or_insert_default(), Some(by))
    })
    .unwrap_or_else(|| Err(no_such_certificate(&change.certificate)))
}

pub(super) fn renew_certificate(state: &mut State, change: proto::RenewCertificate) -> Applied {
    let kept = certificate_at(state, &change.certificate)?;
    if !matches!(
        kept.certificate
            .as_ref()
            .and_then(|certificate| certificate.source.as_ref()),
        Some(Source::Issuer(_))
    ) {
        return Err(proto::NotIssued {
            certificate: change.certificate,
        }
        .into());
    }
    change_certificate(state, &change.certificate, |kept| kept.renewing = true);
    Ok(certificate_answer(state, &change.certificate))
}

pub(super) fn remove_certificate(state: &mut State, change: proto::RemoveCertificate) -> Applied {
    certificate_at(state, &change.certificate)?;
    if state
        .table::<Hosts>()
        .in_order()
        .any(|host| host.certificate.as_deref() == Some(change.certificate.as_str()))
        || state
            .own_names
            .iter()
            .any(|own| own.certificate == change.certificate)
    {
        return Err(proto::CertificateInUse {
            certificate: change.certificate,
        }
        .into());
    }
    let hostnames = hostnames_of(state, &change.certificate);
    state.delete::<Certificates>(&change.certificate);
    unprove(state, &change.certificate, &hostnames);
    Ok(removed(change.certificate))
}

const PROOF_TTL: u64 = 60;

fn hostnames_of(state: &State, id: &str) -> Vec<String> {
    state
        .table::<Certificates>()
        .get(&id.to_owned())
        .and_then(|kept| kept.certificate.as_ref())
        .map(|certificate| certificate.hostnames.clone())
        .unwrap_or_default()
}

pub fn proof_name(hostname: &str) -> String {
    let name = dns_name(hostname);
    format!(
        "_acme-challenge.{}",
        name.strip_prefix("*.").unwrap_or(&name)
    )
}

pub(super) fn acme_account(
    state: &mut crate::state::State,
    account: proto::AcmeAccount,
) -> Applied {
    given(&account.issuer, "the issuer the account is made with")?;
    given(&account.directory, "the directory the account is made with")?;
    if account.credentials.is_empty() {
        return Err(malformed("the account's sealed credentials"));
    }
    state.delete::<crate::state::Accounts>(&account.issuer);
    let Ok(_) = state.put::<crate::state::Accounts>(account);
    Ok(Answer::of(&proto::Noted {}))
}

pub(super) fn prove(state: &mut State, prove: proto::Prove) -> Applied {
    certificate_at(state, &prove.certificate)?;
    let mut records: Vec<(String, String, String)> = Vec::with_capacity(prove.dns.len());
    for proof in &prove.dns {
        let name = dns_name(&proof.name);
        if !name.starts_with("_acme-challenge.") || proof.value.is_empty() {
            return Err(malformed("a TXT record under _acme-challenge with a value"));
        }
        let Some(zone) = zone_of(state, &name).map(|zone| zone.id.clone()) else {
            return Err(proto::OutsideZones { hostname: name }.into());
        };
        records.push((zone, name, proof.value.clone()));
    }
    for http in &prove.http {
        if http.token.is_empty() || http.answer.is_empty() {
            return Err(malformed("an HTTP challenge's token and answer"));
        }
    }
    for (zone, name, value) in records {
        change_zone(state, &zone, |zone| {
            match zone.records.iter_mut().find(|record| {
                record.name == name
                    && record.kind() == proto::RecordKind::Txt
                    && record.by() == By::Cluster
            }) {
                Some(record) if record.values.contains(&value) => {}
                Some(record) => record.values.push(value),
                None => zone.records.push(proto::DnsRecord {
                    name,
                    kind: proto::RecordKind::Txt as i32,
                    values: vec![value],
                    ttl: PROOF_TTL,
                    by: By::Cluster as i32,
                }),
            }
        });
    }
    for http in prove.http {
        state.challenges.retain(|known| known.token != http.token);
        state.challenges.push(proto::Http01 {
            certificate: prove.certificate.clone(),
            ..http
        });
    }
    Ok(certificate_answer(state, &prove.certificate))
}

pub(super) fn proved(state: &mut State, certificate: &str) -> Applied {
    certificate_at(state, certificate)?;
    let hostnames = hostnames_of(state, certificate);
    unprove(state, certificate, &hostnames);
    Ok(certificate_answer(state, certificate))
}

fn unprove(state: &mut State, certificate: &str, hostnames: &[String]) {
    state
        .challenges
        .retain(|challenge| challenge.certificate != certificate);
    let names: Vec<String> = hostnames.iter().map(|name| proof_name(name)).collect();
    rewrite_zones(state, |zone| {
        zone.records.retain(|record| {
            !(names.contains(&record.name)
                && record.kind() == proto::RecordKind::Txt
                && record.by() == By::Cluster)
        });
    });
}

pub(super) fn forget_machine(state: &mut State, machine: &str) {
    for port in &mut state.ports {
        if port.to.as_ref().is_some_and(|to| to.machine == machine) {
            port.to = None;
        }
    }
    let pointing: Vec<String> = state
        .table::<Hosts>()
        .on::<HostByMachine>(&machine.to_owned())
        .map(|host| host.id.clone())
        .collect();
    for host in pointing {
        change_host(state, &host, |host| host.to = None);
    }
    for kept in &mut state.gateways {
        if let Some(gateway) = kept.gateway.as_mut()
            && gateway.to.as_deref() == Some(machine)
        {
            gateway.to = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Outcome, apply_to};
    use super::*;
    use crate::state::{Certificates, Hosts, State, Zones};
    use proto::change::Change;

    fn apply(state: &mut State, change: proto::Change) -> Outcome {
        apply_to(state, change)
    }

    fn run(state: &mut State, change: Change) -> Outcome {
        apply(
            state,
            proto::Change {
                change: Some(change),
            },
        )
    }

    fn run_held(state: &mut crate::state::State, change: Change) -> Outcome {
        super::super::apply_to(
            state,
            proto::Change {
                change: Some(change),
            },
        )
    }

    fn done<M: prost::Message + Default>(outcome: Outcome) -> M {
        match outcome {
            Outcome::Done(answer) => answer.decode().unwrap(),
            Outcome::Refused(refusal) => panic!("refused: {refusal:?}"),
        }
    }

    fn refused(outcome: Outcome) -> Refusal {
        match outcome {
            Outcome::Done(answer) => panic!("done: {answer:?}"),
            Outcome::Refused(refusal) => refusal,
        }
    }

    fn machine(id: &str, kind: model::Kind) -> proto::Placed {
        proto::Placed {
            id: String::from(id),
            shape: Some(model::Shape {
                kind: kind as i32,
                devices: vec![model::Device {
                    kind: Some(model::device::Kind::Net(model::NetDevice {
                        name: String::from("eth0"),
                        ..Default::default()
                    })),
                }],
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn first_zone(state: &State) -> &proto::Zone {
        state.table::<Zones>().in_order().next().expect("a zone")
    }

    fn first_host(state: &State) -> &proto::Host {
        state.table::<Hosts>().in_order().next().expect("a host")
    }

    fn first_certificate(state: &State) -> &proto::KeptCertificate {
        state
            .table::<Certificates>()
            .in_order()
            .next()
            .expect("a certificate")
    }

    fn cluster() -> State {
        let mut state = State::default();
        state.machines.push(machine("m-1", model::Kind::Oci));
        state.machines.push(machine("m-efi", model::Kind::Efi));
        state.ranges.push(proto::Range {
            name: String::from("web"),
            r#use: proto::RangeUse::Hosts as i32,
            blocks: vec![String::from("198.51.100.10")],
            held: vec![proto::range::Held {
                address: String::from("198.51.100.10"),
                by: String::from("ingress-0"),
            }],
            only: Vec::new(),
        });
        state
    }

    fn range(name: &str, use_: proto::RangeUse, blocks: &[&str]) -> proto::RangeConfig {
        proto::RangeConfig {
            name: String::from(name),
            r#use: use_ as i32,
            blocks: blocks.iter().map(|block| String::from(*block)).collect(),
            only: Vec::new(),
        }
    }

    fn ask(
        range: proto::RangeConfig,
        address: Option<&str>,
        port: Option<model::port_or_range::PortOrRange>,
        seed: u64,
    ) -> proto::Allocation {
        proto::Allocation {
            range: Some(range),
            protocol: proto::Protocol::Tcp as i32,
            address: address.map(String::from),
            port: port.map(|port| model::PortOrRange {
                port_or_range: Some(port),
            }),
            seed,
        }
    }

    fn allocate(id: &str, ask: proto::Allocation) -> Change {
        Change::AllocatePort(proto::AllocatePort {
            id: String::from(id),
            ask: Some(ask),
            ..Default::default()
        })
    }

    fn ports(blocks: &[&str]) -> proto::RangeConfig {
        range("edge", proto::RangeUse::Ports, blocks)
    }

    fn one(port: u32) -> Option<model::port_or_range::PortOrRange> {
        Some(model::port_or_range::PortOrRange::Port(port))
    }

    #[test]
    fn blocks_hold_the_addresses_under_their_prefix() {
        let block = Block::parse("203.0.113.5/30").unwrap();
        assert!(block.contains("203.0.113.4".parse().unwrap()));
        assert!(block.contains("203.0.113.7".parse().unwrap()));
        assert!(!block.contains("203.0.113.8".parse().unwrap()));
        assert!(!block.contains("::1".parse().unwrap()));
        assert!(Block::parse("2001:db8::/64").is_some());
        assert!(Block::parse("203.0.113.0/33").is_none());
        assert!(Block::parse("nonsense").is_none());
    }

    #[test]
    fn names_are_under_zones_and_covered_by_one_level_of_wildcard() {
        assert!(under("a.example.com", "example.com"));
        assert!(under("example.com", "example.com"));
        assert!(!under("badexample.com", "example.com"));
        assert!(covers("*.preview.example.com", "a.preview.example.com"));
        assert!(!covers("*.preview.example.com", "preview.example.com"));
        assert!(!covers("*.preview.example.com", "a.b.preview.example.com"));
        assert!(covers("app.example.com", "app.example.com"));
        assert_eq!(dns_name("App.Example.COM."), "app.example.com");
    }

    #[test]
    fn a_port_asked_for_is_given_once_and_then_taken() {
        let mut state = cluster();
        let range = ports(&["203.0.113.0/31"]);
        let port: proto::PublicPort = done(run(
            &mut state,
            allocate(
                "port-1",
                ask(range.clone(), Some("203.0.113.1"), one(22), 1),
            ),
        ));
        assert_eq!((port.address.as_str(), port.port), ("203.0.113.1", 22));
        assert_eq!(port.range, "edge");
        let taken = refused(run(
            &mut state,
            allocate(
                "port-2",
                ask(range.clone(), Some("203.0.113.1"), one(22), 2),
            ),
        ));
        assert_eq!(
            taken.decode::<proto::PortTaken>().unwrap(),
            proto::PortTaken {
                port: 22,
                address: Some(String::from("203.0.113.1"))
            }
        );
        let mut udp = ask(range.clone(), Some("203.0.113.1"), one(22), 3);
        udp.set_protocol(proto::Protocol::Udp);
        done::<proto::PublicPort>(run(&mut state, allocate("port-3", udp)));
        let other: proto::PublicPort = done(run(
            &mut state,
            allocate("port-4", ask(range.clone(), None, one(22), 4)),
        ));
        assert_eq!(other.address, "203.0.113.0");
        let everywhere = refused(run(
            &mut state,
            allocate("port-5", ask(range, None, one(22), 5)),
        ));
        assert_eq!(
            everywhere.decode::<proto::PortTaken>().unwrap(),
            proto::PortTaken {
                port: 22,
                address: None
            }
        );
    }

    #[test]
    fn a_span_runs_out_and_a_range_for_hosts_gives_no_ports() {
        let mut state = cluster();
        let span = || {
            Some(model::port_or_range::PortOrRange::Ports(model::PortRange {
                from: 8000,
                to: 8001,
            }))
        };
        let range = ports(&["203.0.113.9"]);
        let first: proto::PublicPort = done(run(
            &mut state,
            allocate("p-1", ask(range.clone(), None, span(), 7)),
        ));
        let second: proto::PublicPort = done(run(
            &mut state,
            allocate("p-2", ask(range.clone(), None, span(), 7)),
        ));
        assert_ne!(first.port, second.port);
        let none = refused(run(
            &mut state,
            allocate("p-3", ask(range.clone(), None, span(), 7)),
        ));
        assert_eq!(none.code(), tonic::Code::ResourceExhausted);
        assert_eq!(none.detail_type, "virtax.cluster.NoFreePort");
        let outside = refused(run(
            &mut state,
            allocate("p-4", ask(range, Some("203.0.113.10"), None, 7)),
        ));
        assert_eq!(outside.detail_type, "virtax.cluster.NotInRange");
        let hosts = refused(run(
            &mut state,
            allocate("p-5", ask(range_hosts(), None, None, 7)),
        ));
        assert_eq!(hosts.detail_type, "virtax.cluster.NotForPorts");
    }

    fn range_hosts() -> proto::RangeConfig {
        range("web", proto::RangeUse::Hosts, &["198.51.100.10"])
    }

    #[test]
    fn a_port_points_only_at_a_net_of_a_machine_and_forgets_a_removed_one() {
        let mut state = cluster();
        let to = |machine: &str, net: &str| proto::Target {
            machine: String::from(machine),
            net: String::from(net),
            port: 80,
        };
        let mut change = proto::AllocatePort {
            id: String::from("p-1"),
            ask: Some(ask(ports(&["203.0.113.9"]), None, None, 1)),
            to: Some(to("m-2", "eth0")),
            ..Default::default()
        };
        let missing = refused(run(&mut state, Change::AllocatePort(change.clone())));
        assert_eq!(missing.detail_type, "virtax.machine.NoSuchMachine");
        change.to = Some(to("m-1", "eth9"));
        let device = refused(run(&mut state, Change::AllocatePort(change.clone())));
        assert_eq!(device.detail_type, "virtax.machine.NoSuchDevice");
        change.to = Some(to("m-1", "eth0"));
        let port: proto::PublicPort = done(run(&mut state, Change::AllocatePort(change)));
        assert_eq!(port.to, Some(to("m-1", "eth0")));
        forget_machine(&mut state, "m-1");
        assert_eq!(state.ports[0].to, None);
        let released: proto::Removed = done(run(
            &mut state,
            Change::ReleasePort(proto::ReleasePort {
                port: String::from("p-1"),
            }),
        ));
        assert_eq!(released.removed, "p-1");
        assert!(state.ports.is_empty());
    }

    fn key(id: &str, fingerprint: &str) -> proto::NewSshKey {
        proto::NewSshKey {
            id: String::from(id),
            key: format!("ssh-ed25519 {fingerprint}"),
            fingerprint: String::from(fingerprint),
            ..Default::default()
        }
    }

    fn gateway(id: &str, to: Option<&str>) -> Change {
        Change::CreateGateway(proto::CreateGateway {
            id: String::from(id),
            ask: Some(ask(ports(&["203.0.113.9"]), None, one(2222), 1)),
            to: to.map(String::from),
            keys: vec![key("k-1", "SHA256:one"), key("k-2", "SHA256:one")],
            host_key: Some(proto::gateway::HostKey {
                key: String::from("ssh-ed25519 host"),
                fingerprint: String::from("SHA256:host"),
            }),
            sealed_host_key: vec![1, 2, 3],
            ..Default::default()
        })
    }

    #[test]
    fn a_gateway_takes_a_port_keeps_its_host_key_and_its_keys_once() {
        let mut state = cluster();
        let efi = refused(run(&mut state, gateway("g-0", Some("m-efi"))));
        assert_eq!(efi.detail_type, "virtax.machine.NoInit");
        let made: proto::Gateway = done(run(&mut state, gateway("g-1", Some("m-1"))));
        assert_eq!((made.address.as_str(), made.port), ("203.0.113.9", 2222));
        assert_eq!(made.keys.len(), 1);
        assert_eq!(state.gateways[0].host_key, vec![1, 2, 3]);
        let port = refused(run(
            &mut state,
            allocate("p-1", ask(ports(&["203.0.113.9"]), None, one(2222), 1)),
        ));
        assert_eq!(port.detail_type, "virtax.cluster.PortTaken");
        let authorize = |key| {
            Change::AuthorizeSshKey(proto::AuthorizeSshKey {
                gateway: String::from("g-1"),
                key: Some(key),
            })
        };
        let twice = refused(run(&mut state, authorize(key("k-3", "SHA256:one"))));
        assert_eq!(
            twice.decode::<proto::KeyTwice>().unwrap().key,
            String::from("k-1")
        );
        let added: proto::SshKey = done(run(&mut state, authorize(key("k-4", "SHA256:two"))));
        assert_eq!(added.id, "k-4");
        let revoke = |key: &str| {
            Change::RevokeSshKey(proto::RevokeSshKey {
                gateway: String::from("g-1"),
                key: String::from(key),
            })
        };
        done::<proto::Revoked>(run(&mut state, revoke("k-4")));
        let gone = refused(run(&mut state, revoke("k-4")));
        assert_eq!(gone.detail_type, "virtax.cluster.NoSuchSshKey");
        done::<proto::Removed>(run(
            &mut state,
            Change::RemoveGateway(proto::RemoveGateway {
                gateway: String::from("g-1"),
            }),
        ));
        done::<proto::PublicPort>(run(
            &mut state,
            allocate("p-2", ask(ports(&["203.0.113.9"]), None, one(2222), 1)),
        ));
    }

    fn zone(id: &str, domain: &str) -> Change {
        Change::CreateZone(proto::CreateZone {
            id: String::from(id),
            domain: String::from(domain),
            ..Default::default()
        })
    }

    fn record(name: &str, kind: proto::RecordKind) -> Change {
        Change::SetRecord(proto::SetRecord {
            zone: String::from("z-1"),
            name: String::from(name),
            kind: kind as i32,
            values: vec![String::from("v")],
            ttl: 300,
        })
    }

    fn host(id: &str, hostname: &str, choice: Option<Choice>) -> Change {
        Change::CreateHost(proto::CreateHost {
            id: String::from(id),
            hostname: String::from(hostname),
            to: Some(proto::HostTarget {
                machine: String::from("m-1"),
                port: 8080,
            }),
            certificate: Some(proto::HostCertificate { choice }),
            ..Default::default()
        })
    }

    fn issued(id: &str, proof: proto::Proof) -> Option<Choice> {
        Some(Choice::Issued(proto::IssuedFor {
            id: String::from(id),
            made: None,
            issuer: Some(proto::IssuerChosen {
                name: String::from("le"),
                proof: proof as i32,
            }),
        }))
    }

    #[test]
    fn a_zone_keeps_the_callers_records_and_the_clusters_for_its_hosts() {
        let mut state = cluster();
        done::<proto::Zone>(run(&mut state, zone("z-1", "Example.com.")));
        let taken = refused(run(&mut state, zone("z-2", "a.example.com")));
        assert_eq!(taken.decode::<proto::ZoneTaken>().unwrap().zone, "z-1");
        let set: proto::Zone = done(run(
            &mut state,
            record("www.example.com", proto::RecordKind::Txt),
        ));
        assert_eq!(set.records.len(), 1);
        let outside = refused(run(
            &mut state,
            record("www.example.org", proto::RecordKind::Txt),
        ));
        assert_eq!(outside.detail_type, "virtax.cluster.NotInZone");
        let made: proto::Host = done(run(
            &mut state,
            host("h-1", "app.example.com", issued("c-1", proto::Proof::Dns01)),
        ));
        assert_eq!(
            made.dns,
            Some(Dns::Cluster(proto::host::ByCluster {
                zone: String::from("z-1")
            }))
        );
        assert_eq!(made.certificate.as_deref(), Some("c-1"));
        assert_eq!(first_zone(&state).records.len(), 2);
        let by_cluster = refused(run(
            &mut state,
            record("app.example.com", proto::RecordKind::A),
        ));
        assert_eq!(by_cluster.detail_type, "virtax.cluster.MadeByCluster");
        let in_use = refused(run(
            &mut state,
            Change::RemoveZone(proto::RemoveZone {
                zone: String::from("z-1"),
            }),
        ));
        assert_eq!(in_use.detail_type, "virtax.cluster.ZoneInUse");
        let shown = refused(run(
            &mut state,
            Change::RemoveCertificate(proto::RemoveCertificate {
                certificate: String::from("c-1"),
            }),
        ));
        assert_eq!(shown.detail_type, "virtax.cluster.CertificateInUse");
        done::<proto::Removed>(run(
            &mut state,
            Change::RemoveHost(proto::RemoveHost {
                host: String::from("h-1"),
            }),
        ));
        assert_eq!(first_zone(&state).records.len(), 1);
        assert!(state.table::<Certificates>().is_empty());
        let unset = |name: &str| {
            Change::UnsetRecord(proto::UnsetRecord {
                zone: String::from("z-1"),
                name: String::from(name),
                kind: proto::RecordKind::Txt as i32,
            })
        };
        done::<proto::Zone>(run(&mut state, unset("www.example.com")));
        let none = refused(run(&mut state, unset("www.example.com")));
        assert_eq!(none.detail_type, "virtax.cluster.NoSuchRecord");
        done::<proto::Removed>(run(
            &mut state,
            Change::RemoveZone(proto::RemoveZone {
                zone: String::from("z-1"),
            }),
        ));
    }

    #[test]
    fn a_host_has_a_name_of_its_own_and_a_certificate_that_covers_it() {
        let mut state = cluster();
        let wildcard = refused(run(
            &mut state,
            host("h-0", "*.example.com", issued("c-0", proto::Proof::Http01)),
        ));
        assert_eq!(wildcard.detail_type, "virtax.cluster.CannotProveWildcard");
        let outside = refused(run(
            &mut state,
            host("h-0", "app.example.com", issued("c-0", proto::Proof::Dns01)),
        ));
        assert_eq!(outside.detail_type, "virtax.cluster.OutsideZones");
        let made: proto::Host = done(run(
            &mut state,
            host(
                "h-1",
                "app.example.com",
                issued("c-1", proto::Proof::Http01),
            ),
        ));
        assert_eq!(
            made.dns,
            Some(Dns::Owner(proto::host::ByOwner {
                addresses: vec![String::from("198.51.100.10")]
            }))
        );
        let twice = refused(run(
            &mut state,
            host(
                "h-2",
                "APP.example.com",
                issued("c-2", proto::Proof::Http01),
            ),
        ));
        assert_eq!(twice.detail_type, "virtax.cluster.HostNameTaken");
        let wide: proto::Certificate = done(run(
            &mut state,
            Change::IssueCertificate(proto::IssueCertificate {
                id: String::from("c-wide"),
                hostnames: vec![String::from("*.example.com")],
                issuer: Some(proto::IssuerChosen {
                    name: String::from("ca"),
                    proof: proto::Proof::Signed as i32,
                }),
                ..Default::default()
            }),
        ));
        assert_eq!(wide.state(), proto::certificate::State::Pending);
        let certify = |certificate: &str| {
            Change::CertifyHost(proto::CertifyHost {
                host: String::from("h-1"),
                certificate: Some(proto::HostCertificate {
                    choice: Some(Choice::Certificate(String::from(certificate))),
                }),
            })
        };
        let certified: proto::Host = done(run(&mut state, certify("c-wide")));
        assert_eq!(certified.certificate.as_deref(), Some("c-wide"));
        assert_eq!(state.table::<Certificates>().len(), 1);
        let mut pass = host("h-3", "b.example.com", None);
        if let Change::CreateHost(create) = &mut pass {
            create.set_mode(proto::Mode::Pass);
        }
        let passing: proto::Host = done(run(&mut state, pass));
        assert_eq!(passing.certificate, None);
        let unneeded = refused(run(
            &mut state,
            Change::CertifyHost(proto::CertifyHost {
                host: String::from("h-3"),
                certificate: Some(proto::HostCertificate {
                    choice: Some(Choice::Certificate(String::from("c-wide"))),
                }),
            }),
        ));
        assert_eq!(unneeded.detail_type, "virtax.cluster.Unneeded");
        let not_covered = refused(run(
            &mut state,
            host(
                "h-4",
                "x.example.org",
                Some(Choice::Certificate(String::from("c-wide"))),
            ),
        ));
        assert_eq!(not_covered.detail_type, "virtax.cluster.NotCovered");
        let renewed: proto::Certificate = done(run(
            &mut state,
            Change::RenewCertificate(proto::RenewCertificate {
                certificate: String::from("c-wide"),
            }),
        ));
        assert_eq!(renewed.id, "c-wide");
        assert!(first_certificate(&state).renewing);
    }

    #[test]
    fn an_acme_proof_is_kept_in_the_zone_and_the_challenges_until_the_certificate_is_proved() {
        let mut state = State::default();
        done::<proto::Zone>(run(
            &mut state,
            Change::CreateZone(proto::CreateZone {
                id: String::from("z-1"),
                domain: String::from("example.com"),
                ..Default::default()
            }),
        ));
        done::<proto::Certificate>(run(
            &mut state,
            Change::IssueCertificate(proto::IssueCertificate {
                id: String::from("c-1"),
                hostnames: vec![String::from("example.com"), String::from("*.example.com")],
                issuer: Some(proto::IssuerChosen {
                    name: String::from("le"),
                    proof: proto::Proof::Dns01 as i32,
                }),
                ..Default::default()
            }),
        ));
        let proof = |value: &str| proto::DnsProof {
            name: String::from("_acme-challenge.Example.com."),
            value: String::from(value),
        };
        let outside = refused(run(
            &mut state,
            Change::Prove(proto::Prove {
                certificate: String::from("c-1"),
                dns: vec![proto::DnsProof {
                    name: String::from("_acme-challenge.example.org"),
                    value: String::from("v"),
                }],
                http: Vec::new(),
            }),
        ));
        assert_eq!(outside.detail_type, "virtax.cluster.OutsideZones");
        done::<proto::Certificate>(run(
            &mut state,
            Change::Prove(proto::Prove {
                certificate: String::from("c-1"),
                dns: vec![proof("apex"), proof("wild"), proof("apex")],
                http: vec![proto::Http01 {
                    token: String::from("t"),
                    answer: String::from("t.print"),
                    hostname: String::from("example.com"),
                    certificate: String::new(),
                }],
            }),
        ));
        let txt: Vec<&proto::DnsRecord> = first_zone(&state)
            .records
            .iter()
            .filter(|record| record.kind() == proto::RecordKind::Txt)
            .collect();
        assert_eq!(txt.len(), 1);
        assert_eq!(txt[0].name, "_acme-challenge.example.com");
        assert_eq!(txt[0].values, ["apex", "wild"]);
        assert_eq!(txt[0].by(), By::Cluster);
        assert_eq!(state.challenges[0].certificate, "c-1");
        done::<proto::Certificate>(run(
            &mut state,
            Change::Proved(proto::Proved {
                certificate: String::from("c-1"),
            }),
        ));
        assert!(first_zone(&state).records.is_empty());
        assert!(state.challenges.is_empty());
        let mut held = state.clone();
        done::<proto::Noted>(run_held(
            &mut held,
            Change::AcmeAccount(proto::AcmeAccount {
                issuer: String::from("le"),
                directory: String::from("https://acme.example/dir"),
                credentials: vec![1, 2, 3],
            }),
        ));
        done::<proto::Noted>(run_held(
            &mut held,
            Change::AcmeAccount(proto::AcmeAccount {
                issuer: String::from("le"),
                directory: String::from("https://other.example/dir"),
                credentials: vec![4],
            }),
        ));
        let accounts = held.table::<crate::state::Accounts>();
        assert_eq!(accounts.len(), 1);
        assert_eq!(
            accounts
                .get(&String::from("le"))
                .map(|account| account.credentials.clone()),
            Some(vec![4])
        );
    }

    #[test]
    fn an_account_made_again_for_its_issuer_goes_last() {
        let mut held = crate::state::State::default();
        for (issuer, credential) in [("a", 1u8), ("b", 2), ("a", 3)] {
            done::<proto::Noted>(run_held(
                &mut held,
                Change::AcmeAccount(proto::AcmeAccount {
                    issuer: String::from(issuer),
                    directory: String::from("https://x.example/dir"),
                    credentials: vec![credential],
                }),
            ));
        }
        let order: Vec<(String, Vec<u8>)> = held
            .table::<crate::state::Accounts>()
            .in_order()
            .map(|account| (account.issuer.clone(), account.credentials.clone()))
            .collect();
        assert_eq!(
            order,
            [(String::from("b"), vec![2]), (String::from("a"), vec![3])],
            "the account made again replaces the old one and goes last"
        );
    }

    fn own(
        program: proto::own_name::Program,
        hostname: &str,
        certificate: &str,
    ) -> proto::set_own_names::Named {
        let mut name = proto::OwnName {
            program: 0,
            hostname: String::from(hostname),
            certificate: String::from(certificate),
            from: vec![String::from("127.0.0.1/32")],
        };
        name.set_program(program);
        proto::set_own_names::Named {
            name: Some(name),
            issuer: Some(proto::IssuerChosen {
                name: String::from("le"),
                proof: proto::Proof::Dns01 as i32,
            }),
        }
    }

    #[test]
    fn the_clusters_own_names_get_certificates_and_records_and_no_host_takes_them() {
        use proto::own_name::Program;
        let mut state = cluster();
        done::<proto::Zone>(run(&mut state, zone("z-1", "example.com")));
        let set = |names| Change::SetOwnNames(proto::SetOwnNames { names, made: None });
        done::<proto::Noted>(run(
            &mut state,
            set(vec![
                own(Program::Api, "API.example.com.", "c-api"),
                own(Program::Console, "app.example.com", "c-app"),
            ]),
        ));
        assert_eq!(state.own_names[0].hostname, "api.example.com");
        assert!(state.table::<Hosts>().is_empty());
        let pending: Vec<&str> = certificates(&state)
            .filter(|known| known.state() == proto::certificate::State::Pending)
            .map(|known| known.id.as_str())
            .collect();
        assert_eq!(pending, ["c-api", "c-app"]);
        let records = |state: &State, name: &str| {
            first_zone(state)
                .records
                .iter()
                .filter(|record| record.name == name && record.by() == By::Cluster)
                .count()
        };
        assert_eq!(records(&state, "api.example.com"), 1);
        assert_eq!(records(&state, "app.example.com"), 1);
        let taken = refused(run(
            &mut state,
            host("h-1", "app.example.com", issued("c-9", proto::Proof::Dns01)),
        ));
        assert_eq!(taken.detail_type, "virtax.cluster.HostNameTaken");
        let shown = refused(run(
            &mut state,
            Change::RemoveCertificate(proto::RemoveCertificate {
                certificate: String::from("c-api"),
            }),
        ));
        assert_eq!(shown.detail_type, "virtax.cluster.CertificateInUse");
        let outside = refused(run(
            &mut state,
            set(vec![own(Program::Api, "api.example.org", "c-org")]),
        ));
        assert_eq!(outside.detail_type, "virtax.cluster.OutsideZones");

        done::<proto::Noted>(run(
            &mut state,
            set(vec![own(Program::Api, "api.example.com", "c-api")]),
        ));
        assert_eq!(state.own_names.len(), 1);
        assert_eq!(records(&state, "app.example.com"), 0);
        assert_eq!(records(&state, "api.example.com"), 1);
        assert!(certificates(&state).all(|known| known.id != "c-app"));
        done::<proto::Host>(run(
            &mut state,
            host("h-1", "app.example.com", issued("c-9", proto::Proof::Dns01)),
        ));
    }

    #[test]
    fn a_host_is_ready_once_it_resolves_and_its_certificate_is_issued() {
        let mut state = cluster();
        done::<proto::Host>(run(
            &mut state,
            host(
                "h-1",
                "app.example.com",
                issued("c-1", proto::Proof::Http01),
            ),
        ));
        let resolved = |resolves| {
            Change::HostResolved(proto::HostResolved {
                host: String::from("h-1"),
                resolves,
            })
        };
        let seen: proto::Host = done(run(&mut state, resolved(true)));
        assert!(seen.resolves);
        assert!(!seen.ready);
        done::<proto::Certificate>(run(
            &mut state,
            Change::CertificateIssued(proto::CertificateIssued {
                certificate: String::from("c-1"),
                chain: String::from("chain"),
                key: vec![1],
                expires: None,
            }),
        ));
        assert!(first_host(&state).ready);
        done::<proto::Host>(run(&mut state, resolved(false)));
        assert!(!first_host(&state).ready);
        let missing = refused(run(
            &mut state,
            Change::HostResolved(proto::HostResolved {
                host: String::from("h-9"),
                resolves: true,
            }),
        ));
        assert_eq!(missing.detail_type, "virtax.cluster.NoSuchHost");
    }
}
