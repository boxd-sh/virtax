use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use ipnet::Ipv4Net;
use netgauze_bgp_pkt::BgpMessage;
use netgauze_bgp_pkt::codec::BgpCodec;
use netgauze_bgp_pkt::community::{
    EvpnExtendedCommunity, ExtendedCommunity, TransitiveFourOctetExtendedCommunity,
    TransitiveOpaqueExtendedCommunity, TransitiveTwoOctetExtendedCommunity,
};
use netgauze_bgp_pkt::nlri::{
    EthernetSegmentIdentifier, EthernetTag, Ipv4Unicast, Ipv4UnicastAddress, L2EvpnAddress,
    L2EvpnIpPrefixRoute, L2EvpnIpv4PrefixRoute, L2EvpnRoute, MacAddress, MplsLabel,
    RouteDistinguisher,
};
use netgauze_bgp_pkt::path_attribute::{
    As4PathSegment, AsPath, AsPathSegmentType, ExtendedCommunities, MpReach, MpUnreach, Origin,
    PathAttribute, PathAttributeValue,
};
use netgauze_bgp_pkt::update::BgpUpdateMessage;
use netgauze_bgp_pkt::wire::deserializer::BgpParsingContext;
use netgauze_parse_utils::WritablePdu;

use crate::config::{AsNumber, EndpointAddress};

pub const LONGEST: usize = 4096;
pub const MOST_TARGETS: usize = 400;
const SHORT_HEADER: usize = 3;
const VXLAN: u8 = 8;
const ENCAPSULATION: u8 = 0x0c;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Vni(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a routed network's number is a whole number from 1 to 16777215")]
pub struct NotAVni;

impl Vni {
    pub const MOST: u32 = 0x00FF_FFFF;

    /// # Errors
    ///
    /// When the number is 0 or wider than 24 bits.
    pub const fn new(number: u32) -> Result<Self, NotAVni> {
        if number == 0 || number > Self::MOST {
            return Err(NotAVni);
        }
        Ok(Self(number))
    }

    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    fn label(self) -> MplsLabel {
        let [_, high, middle, low] = self.0.to_be_bytes();
        MplsLabel::new([high, middle, low])
    }

    fn from_label(label: &MplsLabel) -> Option<Self> {
        let [high, middle, low] = *label.value();
        Self::new(u32::from_be_bytes([0, high, middle, low])).ok()
    }
}

impl fmt::Display for Vni {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RouteTarget {
    TwoOctetAs { asn: u16, number: u32 },
    FourOctetAs { asn: u32, number: u16 },
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "a route target is two whole numbers with a colon between: a number up to 65535 and then one up to 4294967295, or a number up to 4294967295 and then one up to 65535: {0}"
)]
pub struct NotARouteTarget(String);

impl FromStr for RouteTarget {
    type Err = NotARouteTarget;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let wrong = || NotARouteTarget(text.to_owned());
        let (asn, number) = text.split_once(':').ok_or_else(wrong)?;
        let asn: u32 = asn.parse().map_err(|_| wrong())?;
        let number: u32 = number.parse().map_err(|_| wrong())?;
        match (u16::try_from(asn), u16::try_from(number)) {
            (Ok(asn), _) => Ok(Self::TwoOctetAs { asn, number }),
            (Err(_), Ok(number)) => Ok(Self::FourOctetAs { asn, number }),
            (Err(_), Err(_)) => Err(wrong()),
        }
    }
}

impl fmt::Display for RouteTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TwoOctetAs { asn, number } => write!(f, "{asn}:{number}"),
            Self::FourOctetAs { asn, number } => write!(f, "{asn}:{number}"),
        }
    }
}

impl RouteTarget {
    fn community(self) -> ExtendedCommunity {
        match self {
            Self::TwoOctetAs { asn, number } => ExtendedCommunity::TransitiveTwoOctet(
                TransitiveTwoOctetExtendedCommunity::RouteTarget {
                    global_admin: asn,
                    local_admin: number,
                },
            ),
            Self::FourOctetAs { asn, number } => ExtendedCommunity::TransitiveFourOctet(
                TransitiveFourOctetExtendedCommunity::RouteTarget {
                    global_admin: asn,
                    local_admin: number,
                },
            ),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Targets(BTreeSet<RouteTarget>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a network has at most 400 route targets, so that one of its routes fits in one message")]
pub struct TooManyTargets;

impl Targets {
    /// # Errors
    ///
    /// When there are more than [`MOST_TARGETS`].
    pub fn new(targets: BTreeSet<RouteTarget>) -> Result<Self, TooManyTargets> {
        if targets.len() > MOST_TARGETS {
            return Err(TooManyTargets);
        }
        Ok(Self(targets))
    }

    #[must_use]
    pub const fn get(&self) -> &BTreeSet<RouteTarget> {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RouterAddress([u8; 6]);

impl RouterAddress {
    #[must_use]
    pub const fn new(octets: [u8; 6]) -> Self {
        Self(octets)
    }

    #[must_use]
    pub const fn octets(self) -> [u8; 6] {
        self.0
    }
}

impl fmt::Display for RouterAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Mark(u16);

impl Mark {
    #[must_use]
    pub const fn new(number: u16) -> Self {
        Self(number)
    }

    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Own {
    pub as_number: AsNumber,
    pub endpoint: EndpointAddress,
    pub router: RouterAddress,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Prefix {
    pub mark: Mark,
    pub vni: Vni,
    pub block: Ipv4Net,
    pub targets: Targets,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Family {
    Ipv4,
    Evpn,
}

/// How the speaker reads messages: an attribute it cannot read refuses the whole
/// message, so that nothing of a route is taken without it.
#[must_use]
pub fn codec() -> BgpCodec {
    BgpCodec::new_from_ctx(
        true,
        BgpParsingContext::new(
            true,
            HashMap::new(),
            HashMap::new(),
            false,
            false,
            false,
            true,
        ),
    )
}

fn attribute(optional: bool, transitive: bool, value: PathAttributeValue) -> PathAttribute {
    let built = |extended: bool, value: PathAttributeValue| {
        PathAttribute::from(optional, transitive, false, extended, value).unwrap_or_else(
            |(value, why)| unreachable!("{value:?} is an attribute we build: {why:?}"),
        )
    };
    let short = built(false, value);
    if short.len() - SHORT_HEADER <= usize::from(u8::MAX) {
        return short;
    }
    built(true, short.value().clone())
}

fn packed<T>(items: &[T], build: impl Fn(&[T]) -> BgpMessage) -> Vec<BgpMessage> {
    let mut messages = Vec::new();
    let mut rest = items;
    while let Some(first) = rest.get(..1) {
        let one = WritablePdu::len(&build(first));
        let each = rest.get(..2).map_or(1, |two| {
            WritablePdu::len(&build(two)).saturating_sub(one).max(1)
        });
        let mut count = (LONGEST.saturating_sub(one) / each + 1).clamp(1, rest.len());
        let mut message = build(&rest[..count]);
        while count > 1 && WritablePdu::len(&message) > LONGEST {
            count -= 1;
            message = build(&rest[..count]);
        }
        messages.push(message);
        rest = &rest[count..];
    }
    messages
}

fn origin_and_path(as_number: AsNumber) -> [PathAttribute; 2] {
    [
        attribute(false, true, PathAttributeValue::Origin(Origin::IGP)),
        attribute(
            false,
            true,
            PathAttributeValue::AsPath(AsPath::As4PathSegments(
                vec![As4PathSegment::new(
                    AsPathSegmentType::AsSequence,
                    vec![as_number.get()],
                )]
                .into(),
            )),
        ),
    ]
}

fn update(attributes: Vec<PathAttribute>) -> BgpMessage {
    BgpMessage::Update(BgpUpdateMessage::new(vec![], attributes, vec![]))
}

fn endpoint_nlri(endpoint: EndpointAddress) -> Ipv4UnicastAddress {
    let block = Ipv4Net::from(endpoint.get());
    let unicast = Ipv4Unicast::from_net(block)
        .unwrap_or_else(|_| unreachable!("an endpoint is an address a host may have: {endpoint}"));
    Ipv4UnicastAddress::new(None, unicast)
}

fn distinguisher(endpoint: EndpointAddress, mark: Mark) -> RouteDistinguisher {
    RouteDistinguisher::Ipv4Administrator {
        ip: endpoint.get(),
        number: mark.get(),
    }
}

fn prefix_nlri(endpoint: EndpointAddress, prefix: &Prefix) -> L2EvpnAddress {
    L2EvpnAddress::new(
        None,
        L2EvpnRoute::IpPrefixRoute(L2EvpnIpPrefixRoute::V4(L2EvpnIpv4PrefixRoute::new(
            distinguisher(endpoint, prefix.mark),
            EthernetSegmentIdentifier::new([0; 10]),
            EthernetTag::new(0),
            prefix.block,
            Ipv4Addr::UNSPECIFIED,
            prefix.vni.label(),
        ))),
    )
}

#[must_use]
pub fn announce_endpoint(own: Own, next_hop: Ipv6Addr) -> BgpMessage {
    let mut attributes = Vec::from(origin_and_path(own.as_number));
    attributes.push(attribute(
        true,
        false,
        PathAttributeValue::MpReach(MpReach::Ipv4Unicast {
            next_hop: IpAddr::V6(next_hop),
            next_hop_local: Some(next_hop),
            nlri: vec![endpoint_nlri(own.endpoint)].into(),
        }),
    ));
    update(attributes)
}

fn announcing(own: Own, targets: &Targets, chunk: &[&Prefix]) -> BgpMessage {
    let mut communities: Vec<ExtendedCommunity> = targets
        .get()
        .iter()
        .map(|target| target.community())
        .collect();
    communities.push(ExtendedCommunity::TransitiveOpaque(
        TransitiveOpaqueExtendedCommunity::Unassigned {
            sub_type: ENCAPSULATION,
            value: [0, 0, 0, 0, 0, VXLAN],
        },
    ));
    communities.push(ExtendedCommunity::Evpn(
        EvpnExtendedCommunity::EvpnRoutersMac {
            mac: MacAddress::new(own.router.octets()),
        },
    ));
    let mut attributes = Vec::from(origin_and_path(own.as_number));
    attributes.push(attribute(
        true,
        false,
        PathAttributeValue::MpReach(MpReach::L2Evpn {
            next_hop: IpAddr::V4(own.endpoint.get()),
            nlri: chunk
                .iter()
                .map(|prefix| prefix_nlri(own.endpoint, prefix))
                .collect(),
        }),
    ));
    attributes.push(attribute(
        true,
        true,
        PathAttributeValue::ExtendedCommunities(ExtendedCommunities::new(communities)),
    ));
    update(attributes)
}

#[must_use]
pub fn announce(own: Own, prefixes: &[Prefix]) -> Vec<BgpMessage> {
    let mut by_targets: BTreeMap<&Targets, Vec<&Prefix>> = BTreeMap::new();
    for prefix in prefixes {
        by_targets.entry(&prefix.targets).or_default().push(prefix);
    }
    by_targets
        .into_iter()
        .flat_map(|(targets, prefixes)| packed(&prefixes, |chunk| announcing(own, targets, chunk)))
        .collect()
}

#[must_use]
pub fn withdraw(endpoint: EndpointAddress, prefixes: &[Prefix]) -> Vec<BgpMessage> {
    packed(prefixes, |chunk| {
        update(vec![attribute(
            true,
            false,
            PathAttributeValue::MpUnreach(MpUnreach::L2Evpn {
                nlri: chunk
                    .iter()
                    .map(|prefix| prefix_nlri(endpoint, prefix))
                    .collect(),
            }),
        )])
    })
}

#[must_use]
pub fn end_of_rib(family: Family) -> BgpMessage {
    match family {
        Family::Ipv4 => update(vec![]),
        Family::Evpn => update(vec![attribute(
            true,
            false,
            PathAttributeValue::MpUnreach(MpUnreach::L2Evpn {
                nlri: vec![].into(),
            }),
        )]),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Distinguisher {
    TwoOctetAs { asn: u16, number: u32 },
    Ipv4 { address: Ipv4Addr, number: u16 },
    FourOctetAs { asn: u32, number: u16 },
    Other,
}

impl From<RouteDistinguisher> for Distinguisher {
    fn from(distinguisher: RouteDistinguisher) -> Self {
        match distinguisher {
            RouteDistinguisher::As2Administrator { asn2, number } => {
                Self::TwoOctetAs { asn: asn2, number }
            }
            RouteDistinguisher::Ipv4Administrator { ip, number } => Self::Ipv4 {
                address: ip,
                number,
            },
            RouteDistinguisher::As4Administrator { asn4, number } => {
                Self::FourOctetAs { asn: asn4, number }
            }
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EvpnKey {
    Prefix {
        distinguisher: Distinguisher,
        block: Ipv4Net,
    },
    Host {
        distinguisher: Distinguisher,
        router: RouterAddress,
        address: Ipv4Addr,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Way {
    pub next_hop: Ipv6Addr,
    pub path_length: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reach {
    pub block: Ipv4Net,
    pub vni: Vni,
    pub endpoint: Ipv4Addr,
    pub router: RouterAddress,
    pub targets: BTreeSet<RouteTarget>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Endpoint { block: Ipv4Net, way: Option<Way> },
    Evpn { key: EvpnKey, reach: Option<Reach> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heard {
    EndOfRib(Family),
    Changes(Vec<Change>),
}

struct Attributes {
    path_length: usize,
    loops: bool,
    origin: bool,
    from_peer: bool,
    targets: BTreeSet<RouteTarget>,
    router: Option<RouterAddress>,
}

impl Attributes {
    const fn usable(&self) -> bool {
        self.origin && self.from_peer && !self.loops
    }
}

const fn segment_length(kind: AsPathSegmentType, count: usize) -> usize {
    match kind {
        AsPathSegmentType::AsSequence => count,
        AsPathSegmentType::AsSet => {
            if count == 0 {
                0
            } else {
                1
            }
        }
    }
}

// AS4_PATH is never read: a peer must offer four-octet numbers (the session refuses
// one that does not), so its AS_PATH carries every number whole.
fn attributes_of(update: &BgpUpdateMessage, own: AsNumber, peer: AsNumber) -> Attributes {
    let mut read = Attributes {
        path_length: 0,
        loops: false,
        origin: false,
        from_peer: false,
        targets: BTreeSet::new(),
        router: None,
    };
    for attribute in update.path_attributes() {
        match attribute.value() {
            PathAttributeValue::Origin(_) => read.origin = true,
            PathAttributeValue::AsPath(AsPath::As4PathSegments(segments)) => {
                read.from_peer = segments.first().is_some_and(|first| {
                    first.segment_type() == AsPathSegmentType::AsSequence
                        && first.as_numbers().first() == Some(&peer.get())
                });
                read.path_length = segments
                    .iter()
                    .map(|segment| {
                        segment_length(segment.segment_type(), segment.as_numbers().len())
                    })
                    .sum();
                read.loops = segments
                    .iter()
                    .any(|segment| segment.as_numbers().contains(&own.get()));
            }
            PathAttributeValue::AsPath(AsPath::As2PathSegments(segments)) => {
                read.from_peer = segments.first().is_some_and(|first| {
                    first.segment_type() == AsPathSegmentType::AsSequence
                        && first.as_numbers().first().map(|asn| u32::from(*asn)) == Some(peer.get())
                });
                read.path_length = segments
                    .iter()
                    .map(|segment| {
                        segment_length(segment.segment_type(), segment.as_numbers().len())
                    })
                    .sum();
                read.loops = segments.iter().any(|segment| {
                    segment
                        .as_numbers()
                        .iter()
                        .any(|asn| u32::from(*asn) == own.get())
                });
            }
            PathAttributeValue::ExtendedCommunities(communities) => {
                for community in communities.communities() {
                    match community {
                        ExtendedCommunity::TransitiveTwoOctet(
                            TransitiveTwoOctetExtendedCommunity::RouteTarget {
                                global_admin,
                                local_admin,
                            },
                        ) => {
                            read.targets.insert(RouteTarget::TwoOctetAs {
                                asn: *global_admin,
                                number: *local_admin,
                            });
                        }
                        ExtendedCommunity::TransitiveFourOctet(
                            TransitiveFourOctetExtendedCommunity::RouteTarget {
                                global_admin,
                                local_admin,
                            },
                        ) => {
                            read.targets.insert(RouteTarget::FourOctetAs {
                                asn: *global_admin,
                                number: *local_admin,
                            });
                        }
                        ExtendedCommunity::Evpn(EvpnExtendedCommunity::EvpnRoutersMac { mac }) => {
                            read.router = Some(RouterAddress(*mac.value()));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    read
}

fn evpn_key(route: &L2EvpnRoute) -> Option<(EvpnKey, Option<(Ipv4Net, Vni)>)> {
    match route {
        L2EvpnRoute::IpPrefixRoute(L2EvpnIpPrefixRoute::V4(prefix)) => {
            let interfaceless =
                prefix.gateway().is_unspecified() && prefix.segment_id().value() == &[0; 10];
            Some((
                EvpnKey::Prefix {
                    distinguisher: prefix.rd().into(),
                    block: prefix.prefix(),
                },
                Vni::from_label(prefix.label())
                    .filter(|_| interfaceless)
                    .map(|vni| (prefix.prefix(), vni)),
            ))
        }
        L2EvpnRoute::MacIpAdvertisement(host) => match host.ip() {
            Some(IpAddr::V4(address)) => Some((
                EvpnKey::Host {
                    distinguisher: host.rd().into(),
                    router: RouterAddress(*host.mac().value()),
                    address,
                },
                host.mpls_label2()
                    .and_then(Vni::from_label)
                    .map(|vni| (Ipv4Net::from(address), vni)),
            )),
            Some(IpAddr::V6(_)) | None => None,
        },
        _ => None,
    }
}

fn is_evpn_end_of_rib(update: &BgpUpdateMessage) -> bool {
    match update.path_attributes() {
        [only] => {
            update.withdraw_routes().is_empty()
                && update.nlri().is_empty()
                && matches!(only.value(), PathAttributeValue::MpUnreach(MpUnreach::L2Evpn { nlri }) if nlri.is_empty())
        }
        _ => false,
    }
}

fn endpoint_change(address: &Ipv4UnicastAddress, way: Option<Way>) -> Change {
    Change::Endpoint {
        block: address.network().address(),
        way,
    }
}

/// What an UPDATE from the peer of number `peer` says. A route without ORIGIN, or
/// whose AS_PATH does not begin with the peer's number (RFC 4271 6.3), or that holds
/// our own, is taken as withdrawn (RFC 7606 3(d), 7.2).
#[must_use]
pub fn hear(update: &BgpUpdateMessage, own: AsNumber, peer: AsNumber) -> Heard {
    if update.path_attributes().is_empty()
        && update.withdraw_routes().is_empty()
        && update.nlri().is_empty()
    {
        return Heard::EndOfRib(Family::Ipv4);
    }
    if is_evpn_end_of_rib(update) {
        return Heard::EndOfRib(Family::Evpn);
    }
    let read = attributes_of(update, own, peer);
    let usable = read.usable();
    let mut changes: Vec<Change> = update
        .withdraw_routes()
        .iter()
        .chain(update.nlri())
        .map(|address| endpoint_change(address, None))
        .collect();
    for attribute in update.path_attributes() {
        match attribute.value() {
            PathAttributeValue::MpReach(MpReach::Ipv4Unicast {
                next_hop,
                next_hop_local,
                nlri,
            }) => {
                let hop = next_hop_local.or(match next_hop {
                    IpAddr::V6(hop) => Some(*hop),
                    IpAddr::V4(_) => None,
                });
                for address in nlri.iter() {
                    let way = hop.filter(|_| usable).map(|next_hop| Way {
                        next_hop,
                        path_length: read.path_length,
                    });
                    changes.push(endpoint_change(address, way));
                }
            }
            PathAttributeValue::MpUnreach(MpUnreach::Ipv4Unicast { nlri }) => {
                changes.extend(nlri.iter().map(|address| endpoint_change(address, None)));
            }
            PathAttributeValue::MpReach(MpReach::L2Evpn { next_hop, nlri }) => {
                let endpoint = match next_hop {
                    IpAddr::V4(endpoint) => Some(*endpoint),
                    IpAddr::V6(_) => None,
                };
                for address in nlri.iter() {
                    let Some((key, reached)) = evpn_key(address.route()) else {
                        continue;
                    };
                    let reach = match (reached, read.router, endpoint) {
                        (Some((block, vni)), Some(router), Some(endpoint)) if usable => {
                            Some(Reach {
                                block,
                                vni,
                                endpoint,
                                router,
                                targets: read.targets.clone(),
                            })
                        }
                        _ => None,
                    };
                    changes.push(Change::Evpn { key, reach });
                }
            }
            PathAttributeValue::MpUnreach(MpUnreach::L2Evpn { nlri }) => {
                for address in nlri.iter() {
                    if let Some((key, _)) = evpn_key(address.route()) {
                        changes.push(Change::Evpn { key, reach: None });
                    }
                }
            }
            _ => {}
        }
    }
    Heard::Changes(changes)
}

#[cfg(test)]
#[path = "wire_tests.rs"]
mod tests;
