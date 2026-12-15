use std::num::NonZeroU32;

use bytes::BytesMut;
use netgauze_bgp_pkt::codec::BgpCodec;
use netgauze_bgp_pkt::nlri::MacIpAdvertisement;
use tokio_util::codec::{Decoder, Encoder};

use super::*;

fn own() -> Own {
    Own {
        as_number: AsNumber::new(NonZeroU32::new(65012).expect("not zero")),
        endpoint: EndpointAddress::new(Ipv4Addr::new(10, 255, 0, 12)).expect("an endpoint"),
        router: RouterAddress::new([0x76, 0x4d, 0xea, 0x24, 0x4d, 0x10]),
    }
}

fn bytes(message: BgpMessage) -> Vec<u8> {
    let mut buffer = BytesMut::new();
    BgpCodec::new(true)
        .encode(message, &mut buffer)
        .expect("written");
    buffer.to_vec()
}

fn read(wire: &[u8]) -> BgpMessage {
    let mut buffer = BytesMut::from(wire);
    codec()
        .decode(&mut buffer)
        .expect("readable")
        .expect("whole")
        .0
}

fn hex(text: &str) -> Vec<u8> {
    let text: String = text.split_whitespace().collect();
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex"))
        .collect()
}

fn prefix(block: &str, vni: u32, mark: u16, targets: &[&str]) -> Prefix {
    Prefix {
        mark: Mark::new(mark),
        vni: Vni::new(vni).expect("a VNI"),
        block: block.parse().expect("a block"),
        targets: Targets::new(
            targets
                .iter()
                .map(|target| target.parse().expect("a target"))
                .collect(),
        )
        .expect("not too many"),
    }
}

#[test]
fn a_route_target_is_read_in_both_forms() {
    assert_eq!(
        "65000:10042".parse(),
        Ok(RouteTarget::TwoOctetAs {
            asn: 65000,
            number: 10042
        })
    );
    assert_eq!(
        "4200001021:7".parse(),
        Ok(RouteTarget::FourOctetAs {
            asn: 4_200_001_021,
            number: 7
        })
    );
    for wrong in ["65000", "4200001021:70000", "a:1", "1:2:3", ""] {
        assert!(wrong.parse::<RouteTarget>().is_err(), "{wrong}");
    }
}

#[test]
fn a_vni_is_never_zero_and_never_wider_than_24_bits() {
    assert!(Vni::new(0).is_err());
    assert!(Vni::new(0x0100_0000).is_err());
    assert_eq!(Vni::new(0x00FF_FFFF).map(Vni::get), Ok(0x00FF_FFFF));
}

fn update_of(message: BgpMessage) -> BgpUpdateMessage {
    match read(&bytes(message)) {
        BgpMessage::Update(update) => update,
        other => panic!("not an update: {other:?}"),
    }
}

fn leaf_route(route: L2EvpnRoute, path: Vec<u32>, targets: &[&str]) -> BgpMessage {
    let mut communities: Vec<ExtendedCommunity> = targets
        .iter()
        .map(|target| target.parse::<RouteTarget>().expect("a target").community())
        .collect();
    communities.push(ExtendedCommunity::Evpn(
        EvpnExtendedCommunity::EvpnRoutersMac {
            mac: MacAddress::new([0xa6, 0x51, 0x0a, 0xb2, 0x33, 0xe2]),
        },
    ));
    update(vec![
        attribute(false, true, PathAttributeValue::Origin(Origin::IGP)),
        attribute(
            false,
            true,
            PathAttributeValue::AsPath(AsPath::As4PathSegments(
                vec![As4PathSegment::new(AsPathSegmentType::AsSequence, path)].into(),
            )),
        ),
        attribute(
            true,
            false,
            PathAttributeValue::MpReach(MpReach::L2Evpn {
                next_hop: IpAddr::V4(Ipv4Addr::new(10, 255, 0, 1)),
                nlri: vec![L2EvpnAddress::new(None, route)].into(),
            }),
        ),
        attribute(
            true,
            true,
            PathAttributeValue::ExtendedCommunities(ExtendedCommunities::new(communities)),
        ),
    ])
}

fn host_route(label2: Option<u32>) -> L2EvpnRoute {
    L2EvpnRoute::MacIpAdvertisement(MacIpAdvertisement::new(
        RouteDistinguisher::Ipv4Administrator {
            ip: Ipv4Addr::new(10, 255, 0, 1),
            number: 3,
        },
        EthernetSegmentIdentifier::new([0; 10]),
        EthernetTag::new(0),
        MacAddress::new([0x02, 0xb5, 0x3a, 0xe7, 0xd1, 0xc7]),
        Some(IpAddr::V4(Ipv4Addr::new(10, 60, 1, 10))),
        Vni::new(2001).expect("a VNI").label(),
        label2.map(|vni| Vni::new(vni).expect("a VNI").label()),
    ))
}

#[test]
fn a_host_route_is_taken_by_its_second_number() {
    let heard = hear(
        &update_of(leaf_route(
            host_route(Some(1001)),
            vec![65201, 65100],
            &["65100:2001", "65100:1001"],
        )),
        own().as_number,
        leaf_number(),
    );
    let Heard::Changes(changes) = heard else {
        panic!("changes: {heard:?}")
    };
    let [
        Change::Evpn {
            reach: Some(reach), ..
        },
    ] = changes.as_slice()
    else {
        panic!("one route: {changes:?}")
    };
    assert_eq!(
        reach.block,
        "10.60.1.10/32".parse::<Ipv4Net>().expect("a block")
    );
    assert_eq!(reach.vni.get(), 1001);
    assert_eq!(reach.endpoint, Ipv4Addr::new(10, 255, 0, 1));
    assert_eq!(reach.router.to_string(), "a6:51:0a:b2:33:e2");
    assert!(
        reach
            .targets
            .contains(&"65100:1001".parse().expect("a target"))
    );
}

#[test]
fn a_host_route_with_one_number_is_passed_over() {
    let heard = hear(
        &update_of(leaf_route(host_route(None), vec![65100], &["65100:2001"])),
        own().as_number,
        leaf_number(),
    );
    assert_eq!(
        heard,
        Heard::Changes(vec![Change::Evpn {
            key: EvpnKey::Host {
                distinguisher: Distinguisher::Ipv4 {
                    address: Ipv4Addr::new(10, 255, 0, 1),
                    number: 3
                },
                router: RouterAddress([0x02, 0xb5, 0x3a, 0xe7, 0xd1, 0xc7]),
                address: Ipv4Addr::new(10, 60, 1, 10),
            },
            reach: None,
        }])
    );
}

#[test]
fn a_route_whose_path_holds_our_own_number_is_not_taken() {
    let route = L2EvpnRoute::IpPrefixRoute(L2EvpnIpPrefixRoute::V4(L2EvpnIpv4PrefixRoute::new(
        RouteDistinguisher::Ipv4Administrator {
            ip: Ipv4Addr::new(10, 255, 0, 1),
            number: 2,
        },
        EthernetSegmentIdentifier::new([0; 10]),
        EthernetTag::new(0),
        "10.60.1.0/24".parse().expect("a block"),
        Ipv4Addr::UNSPECIFIED,
        Vni::new(1001).expect("a VNI").label(),
    )));
    let heard = hear(
        &update_of(leaf_route(
            route,
            vec![65201, 65012, 65100],
            &["65100:1001"],
        )),
        own().as_number,
        leaf_number(),
    );
    let Heard::Changes(changes) = heard else {
        panic!("changes: {heard:?}")
    };
    assert!(
        matches!(changes.as_slice(), [Change::Evpn { reach: None, .. }]),
        "{changes:?}"
    );
}

#[test]
fn an_endpoint_is_learned_with_its_link_local_next_hop() {
    let next_hop: Ipv6Addr = "fe80::44fb:faff:fe21:d50c".parse().expect("an address");
    let leaf = Own {
        as_number: AsNumber::new(NonZeroU32::new(65100).expect("not zero")),
        endpoint: EndpointAddress::new(Ipv4Addr::new(10, 255, 0, 1)).expect("an endpoint"),
        router: own().router,
    };
    let heard = hear(
        &update_of(announce_endpoint(leaf, next_hop)),
        own().as_number,
        leaf.as_number,
    );
    assert_eq!(
        heard,
        Heard::Changes(vec![Change::Endpoint {
            block: "10.255.0.1/32".parse().expect("a block"),
            way: Some(Way {
                next_hop,
                path_length: 1
            }),
        }])
    );
}

#[test]
fn end_of_rib_is_told_apart_for_each_family() {
    assert_eq!(
        hear(
            &update_of(end_of_rib(Family::Ipv4)),
            own().as_number,
            leaf_number()
        ),
        Heard::EndOfRib(Family::Ipv4)
    );
    assert_eq!(
        hear(
            &update_of(end_of_rib(Family::Evpn)),
            own().as_number,
            leaf_number()
        ),
        Heard::EndOfRib(Family::Evpn)
    );
}

#[test]
fn a_withdrawn_prefix_route_is_heard_as_gone() {
    let withdrawn = withdraw(
        own().endpoint,
        &[prefix("10.50.8.20/32", 1001, 1, &["65100:1001"])],
    );
    let [message] = <[BgpMessage; 1]>::try_from(withdrawn).expect("one update");
    let heard = hear(
        &update_of(message),
        AsNumber::new(NonZeroU32::new(65100).expect("not zero")),
        leaf_number(),
    );
    assert_eq!(
        heard,
        Heard::Changes(vec![Change::Evpn {
            key: EvpnKey::Prefix {
                distinguisher: Distinguisher::Ipv4 {
                    address: Ipv4Addr::new(10, 255, 0, 12),
                    number: 1
                },
                block: "10.50.8.20/32".parse().expect("a block"),
            },
            reach: None,
        }])
    );
}

fn captured() -> Vec<Vec<u8>> {
    include_str!("captured/switch-updates.hex")
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(hex)
        .collect()
}

fn heard_from(wire: &[u8]) -> Heard {
    match read(wire) {
        BgpMessage::Update(update) => hear(&update, own().as_number, leaf_number()),
        other => panic!("not an update: {other:?}"),
    }
}

fn changes_from(wire: &[u8]) -> Vec<Change> {
    match heard_from(wire) {
        Heard::Changes(changes) => changes,
        other => panic!("changes: {other:?}"),
    }
}

struct Laid {
    flags: u8,
    kind: u8,
    value: Vec<u8>,
}

fn attributes_in(wire: &[u8]) -> Vec<Laid> {
    let withdrawn = usize::from(u16::from_be_bytes([wire[19], wire[20]]));
    let at = 21 + withdrawn;
    let length = usize::from(u16::from_be_bytes([wire[at], wire[at + 1]]));
    let attributes = &wire[at + 2..at + 2 + length];
    let mut laid = Vec::new();
    let mut at = 0;
    while at < attributes.len() {
        let (flags, kind) = (attributes[at], attributes[at + 1]);
        let (length, start) = if flags & 0x10 == 0 {
            (usize::from(attributes[at + 2]), at + 3)
        } else {
            (
                usize::from(u16::from_be_bytes([attributes[at + 2], attributes[at + 3]])),
                at + 4,
            )
        };
        laid.push(Laid {
            flags,
            kind,
            value: attributes[start..start + length].to_vec(),
        });
        at = start + length;
    }
    assert_eq!(
        at,
        attributes.len(),
        "the attributes fill their length exactly"
    );
    laid
}

fn value_of(wire: &[u8], kind: u8) -> Vec<u8> {
    attributes_in(wire)
        .into_iter()
        .find(|laid| laid.kind == kind)
        .map(|laid| laid.value)
        .expect("the attribute")
}

const MP_REACH: u8 = 14;
const AS_PATH: u8 = 2;
const COMMUNITIES: u8 = 16;

fn leaf_number() -> AsNumber {
    AsNumber::new(NonZeroU32::new(65201).expect("not zero"))
}

fn switch_link() -> Ipv6Addr {
    "fe80::4a1:6cff:fef8:4f29".parse().expect("an address")
}

#[test]
fn the_endpoint_is_written_as_a_switch_writes_its_own() {
    let switch = &captured()[4];
    let ours = bytes(announce_endpoint(
        Own {
            as_number: leaf_number(),
            endpoint: EndpointAddress::new(Ipv4Addr::new(10, 255, 1, 1)).expect("an endpoint"),
            router: own().router,
        },
        switch_link(),
    ));
    assert_eq!(value_of(&ours, MP_REACH), value_of(switch, MP_REACH));
    assert_eq!(value_of(&ours, AS_PATH), value_of(switch, AS_PATH));
}

#[test]
fn a_prefix_route_is_written_as_a_switch_writes_its_own() {
    let switch = &captured()[18];
    let far = Own {
        as_number: leaf_number(),
        endpoint: EndpointAddress::new(Ipv4Addr::new(10, 255, 0, 1)).expect("an endpoint"),
        router: RouterAddress::new([0x1a, 0xce, 0x24, 0x09, 0xa8, 0x76]),
    };
    let [ours] = <[BgpMessage; 1]>::try_from(announce(
        far,
        &[prefix("10.60.1.0/24", 1001, 2, &["65100:1001"])],
    ))
    .expect("one update");
    let ours = bytes(ours);
    assert_eq!(value_of(&ours, MP_REACH), value_of(switch, MP_REACH));
    let communities = |wire: &[u8]| -> BTreeSet<Vec<u8>> {
        value_of(wire, COMMUNITIES)
            .chunks(8)
            .map(<[u8]>::to_vec)
            .collect()
    };
    assert_eq!(communities(&ours), communities(switch));
}

#[test]
fn every_update_a_switch_sent_is_read() {
    let captured = captured();
    for wire in &captured {
        let _ = heard_from(wire);
    }
    assert_eq!(
        changes_from(&captured[0]),
        [Change::Endpoint {
            block: "10.255.0.11/32".parse().expect("a block"),
            way: Some(Way {
                next_hop: switch_link(),
                path_length: 2
            }),
        }]
    );
    assert_eq!(heard_from(&captured[6]), Heard::EndOfRib(Family::Ipv4));
    assert_eq!(heard_from(&captured[8]), Heard::EndOfRib(Family::Evpn));
    let host = changes_from(&captured[16]);
    let [
        Change::Evpn {
            key: EvpnKey::Host { address, .. },
            reach: Some(reach),
        },
    ] = host.as_slice()
    else {
        panic!("a host route with two numbers")
    };
    assert_eq!(*address, Ipv4Addr::new(10, 60, 1, 10));
    assert_eq!(
        reach.vni.get(),
        1001,
        "the second number is the routed network's"
    );
    assert_eq!(reach.endpoint, Ipv4Addr::new(10, 255, 0, 1));
    let prefix_changes = changes_from(&captured[18]);
    let [
        Change::Evpn {
            reach: Some(reach), ..
        },
    ] = prefix_changes.as_slice()
    else {
        panic!("a prefix route")
    };
    assert_eq!(
        reach.block,
        "10.60.1.0/24".parse::<Ipv4Net>().expect("a block")
    );
}

#[test]
fn what_a_switch_sends_back_of_our_own_is_never_taken() {
    let captured = captured();
    assert_eq!(
        changes_from(&captured[2]),
        [Change::Endpoint {
            block: "10.255.0.12/32".parse().expect("a block"),
            way: None,
        }]
    );
    let changes = changes_from(&captured[5]);
    assert_eq!(changes.len(), 2);
    assert!(
        changes
            .iter()
            .all(|change| matches!(change, Change::Evpn { reach: None, .. }))
    );
}

fn without(wire: &[u8], kind: u8) -> Vec<u8> {
    let withdrawn = usize::from(u16::from_be_bytes([wire[19], wire[20]]));
    let at = 21 + withdrawn;
    let kept: Vec<u8> = attributes_in(wire)
        .into_iter()
        .filter(|laid| laid.kind != kind)
        .flat_map(|laid| {
            let mut out = vec![laid.flags | 0x10, laid.kind];
            out.extend_from_slice(
                &u16::try_from(laid.value.len())
                    .expect("short")
                    .to_be_bytes(),
            );
            out.extend_from_slice(&laid.value);
            out
        })
        .collect();
    let mut out = wire[..at].to_vec();
    out.extend_from_slice(&u16::try_from(kept.len()).expect("short").to_be_bytes());
    out.extend_from_slice(&kept);
    let length = u16::try_from(out.len()).expect("short");
    out[16..18].copy_from_slice(&length.to_be_bytes());
    out
}

#[test]
fn a_route_without_its_path_or_origin_is_taken_as_withdrawn() {
    let captured = captured();
    for kind in [1, AS_PATH] {
        assert_eq!(
            changes_from(&without(&captured[0], kind)),
            [Change::Endpoint {
                block: "10.255.0.11/32".parse().expect("a block"),
                way: None,
            }],
            "without attribute {kind}"
        );
        assert!(matches!(
            changes_from(&without(&captured[18], kind)).as_slice(),
            [Change::Evpn { reach: None, .. }]
        ));
    }
}

#[test]
fn a_malformed_path_refuses_the_message() {
    let mut wire = captured()[18].clone();
    let withdrawn = usize::from(u16::from_be_bytes([wire[19], wire[20]]));
    let mut at = 23 + withdrawn;
    loop {
        let (flags, kind) = (wire[at], wire[at + 1]);
        let start = if flags & 0x10 == 0 { at + 3 } else { at + 4 };
        if kind == AS_PATH {
            wire[start] = 9;
            break;
        }
        let length = if flags & 0x10 == 0 {
            usize::from(wire[at + 2])
        } else {
            usize::from(u16::from_be_bytes([wire[at + 2], wire[at + 3]]))
        };
        at = start + length;
    }
    let mut buffer = BytesMut::from(&wire[..]);
    assert!(codec().decode(&mut buffer).is_err());
}

#[test]
fn a_classic_withdrawal_takes_an_endpoint_back() {
    let mut wire = hex("ffffffffffffffffffffffffffffffff 001c 02 0005 200aff000b 0000");
    let length = u16::try_from(wire.len()).expect("short");
    wire[16..18].copy_from_slice(&length.to_be_bytes());
    assert_eq!(
        changes_from(&wire),
        [Change::Endpoint {
            block: "10.255.0.11/32".parse().expect("a block"),
            way: None,
        }]
    );
}

fn reaching(reach: MpReach) -> BgpMessage {
    update(vec![
        attribute(false, true, PathAttributeValue::Origin(Origin::IGP)),
        attribute(
            false,
            true,
            PathAttributeValue::AsPath(AsPath::As4PathSegments(
                vec![As4PathSegment::new(
                    AsPathSegmentType::AsSequence,
                    vec![65201],
                )]
                .into(),
            )),
        ),
        attribute(true, false, PathAttributeValue::MpReach(reach)),
    ])
}

fn prefix_route(gateway: Ipv4Addr, segment: [u8; 10]) -> L2EvpnAddress {
    L2EvpnAddress::new(
        None,
        L2EvpnRoute::IpPrefixRoute(L2EvpnIpPrefixRoute::V4(L2EvpnIpv4PrefixRoute::new(
            RouteDistinguisher::Ipv4Administrator {
                ip: Ipv4Addr::new(10, 255, 0, 1),
                number: 2,
            },
            EthernetSegmentIdentifier::new(segment),
            EthernetTag::new(0),
            "10.60.1.0/24".parse().expect("a block"),
            gateway,
            Vni::new(1001).expect("a VNI").label(),
        ))),
    )
}

#[test]
fn a_route_whose_next_hop_cannot_be_used_replaces_the_one_before_as_withdrawn() {
    let ipv4_by_ipv4 = reaching(MpReach::Ipv4Unicast {
        next_hop: IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)),
        next_hop_local: None,
        nlri: vec![endpoint_nlri(
            EndpointAddress::new(Ipv4Addr::new(10, 255, 0, 11)).expect("an endpoint"),
        )]
        .into(),
    });
    assert_eq!(
        changes_from(&bytes(ipv4_by_ipv4)),
        [Change::Endpoint {
            block: "10.255.0.11/32".parse().expect("a block"),
            way: None
        }]
    );
    let evpn_by_ipv6 = reaching(MpReach::L2Evpn {
        next_hop: IpAddr::V6(switch_link()),
        nlri: vec![prefix_route(Ipv4Addr::UNSPECIFIED, [0; 10])].into(),
    });
    assert!(matches!(
        changes_from(&bytes(evpn_by_ipv6)).as_slice(),
        [Change::Evpn { reach: None, .. }]
    ));
}

#[test]
fn a_prefix_route_through_a_gateway_or_a_segment_is_passed_over() {
    for route in [
        prefix_route(Ipv4Addr::new(10, 60, 1, 1), [0; 10]),
        prefix_route(Ipv4Addr::UNSPECIFIED, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
    ] {
        let message = reaching(MpReach::L2Evpn {
            next_hop: IpAddr::V4(Ipv4Addr::new(10, 255, 0, 1)),
            nlri: vec![route].into(),
        });
        assert!(matches!(
            changes_from(&bytes(message)).as_slice(),
            [Change::Evpn { reach: None, .. }]
        ));
    }
}

#[test]
fn an_empty_withdrawal_beside_routes_is_no_end_of_rib() {
    let BgpMessage::Update(reach) = reaching(MpReach::L2Evpn {
        next_hop: IpAddr::V4(Ipv4Addr::new(10, 255, 0, 1)),
        nlri: vec![prefix_route(Ipv4Addr::UNSPECIFIED, [0; 10])].into(),
    }) else {
        panic!("an update")
    };
    let mut attributes = reach.path_attributes().to_vec();
    attributes.push(attribute(
        true,
        false,
        PathAttributeValue::MpUnreach(MpUnreach::L2Evpn {
            nlri: vec![].into(),
        }),
    ));
    assert_eq!(changes_from(&bytes(update(attributes))).len(), 1);
}

#[test]
fn a_set_in_the_path_counts_one() {
    let message = update(vec![
        attribute(false, true, PathAttributeValue::Origin(Origin::IGP)),
        attribute(
            false,
            true,
            PathAttributeValue::AsPath(AsPath::As4PathSegments(
                vec![
                    As4PathSegment::new(AsPathSegmentType::AsSequence, vec![65201, 65100]),
                    As4PathSegment::new(AsPathSegmentType::AsSet, vec![65300, 65301, 65302]),
                ]
                .into(),
            )),
        ),
        attribute(
            true,
            false,
            PathAttributeValue::MpReach(MpReach::Ipv4Unicast {
                next_hop: IpAddr::V6(switch_link()),
                next_hop_local: Some(switch_link()),
                nlri: vec![endpoint_nlri(
                    EndpointAddress::new(Ipv4Addr::new(10, 255, 0, 11)).expect("an endpoint"),
                )]
                .into(),
            }),
        ),
    ]);
    let ways = changes_from(&bytes(message));
    let [Change::Endpoint { way: Some(way), .. }] = ways.as_slice() else {
        panic!("one way")
    };
    assert_eq!(way.path_length, 3);
}

fn many(count: u32, vni: u32, targets: usize) -> Vec<Prefix> {
    let target_texts: Vec<String> = (0..targets)
        .map(|n| format!("65100:{}", 1000 + n))
        .collect();
    let target_refs: Vec<&str> = target_texts.iter().map(String::as_str).collect();
    (0..count)
        .map(|n| {
            let [_, _, high, low] = n.to_be_bytes();
            prefix(&format!("10.50.{high}.{low}/32"), vni, 1, &target_refs)
        })
        .collect()
}

fn round_trip(written: Vec<BgpMessage>) -> usize {
    let mut routes = 0;
    for message in written {
        let wire = bytes(message.clone());
        assert!(wire.len() <= LONGEST, "{} bytes", wire.len());
        assert_eq!(wire.len(), WritablePdu::len(&message));
        for laid in attributes_in(&wire) {
            assert_eq!(
                laid.flags & 0x10 != 0,
                laid.value.len() > 255,
                "the extended length bit is set exactly when the value passes 255 bytes"
            );
        }
        assert_eq!(read(&wire), message, "read back as written");
        if let Heard::Changes(changes) = heard_from(&wire) {
            routes += changes.len();
        }
    }
    routes
}

#[test]
fn every_message_written_reads_back_as_written() {
    let own = own();
    assert_eq!(round_trip(vec![announce_endpoint(own, switch_link())]), 1);
    assert_eq!(
        round_trip(vec![end_of_rib(Family::Ipv4), end_of_rib(Family::Evpn)]),
        0
    );
    for (count, targets) in [
        (1, 1),
        (7, 1),
        (8, 1),
        (100, 1),
        (250, 1),
        (7, 30),
        (100, 54),
        (250, MOST_TARGETS),
        (1, MOST_TARGETS),
    ] {
        let prefixes = many(count, 1001, targets);
        assert_eq!(
            round_trip(announce(own, &prefixes)),
            prefixes.len(),
            "{count} routes, {targets} targets"
        );
        assert_eq!(
            round_trip(withdraw(own.endpoint, &prefixes)),
            prefixes.len(),
            "{count} withdrawn"
        );
    }
}

#[test]
fn updates_are_packed_by_their_bytes() {
    let mut prefixes = many(250, 1001, 1);
    prefixes.extend(many(3, 1002, 2));
    let written = announce(own(), &prefixes);
    let sizes: Vec<usize> = written.iter().map(WritablePdu::len).collect();
    assert_eq!(written.len(), 4, "{sizes:?}");
    assert!(
        sizes[..2].iter().all(|size| *size > LONGEST - 40),
        "{sizes:?}"
    );
}

#[test]
fn a_network_has_at_most_four_hundred_targets() {
    let targets = |count: u32| -> BTreeSet<RouteTarget> {
        (0..count)
            .map(|n| RouteTarget::TwoOctetAs {
                asn: 65100,
                number: n,
            })
            .collect()
    };
    assert!(Targets::new(targets(400)).is_ok());
    assert_eq!(Targets::new(targets(401)), Err(TooManyTargets));
}

#[test]
fn a_route_whose_path_does_not_begin_with_the_peer_is_taken_as_withdrawn() {
    let captured = captured();
    let somebody_else = AsNumber::new(NonZeroU32::new(65202).expect("not zero"));
    let BgpMessage::Update(update) = read(&captured[0]) else {
        panic!("an update")
    };
    assert_eq!(
        hear(&update, own().as_number, somebody_else),
        Heard::Changes(vec![Change::Endpoint {
            block: "10.255.0.11/32".parse().expect("a block"),
            way: None,
        }])
    );
    let BgpMessage::Update(update) = read(&captured[18]) else {
        panic!("an update")
    };
    let Heard::Changes(changes) = hear(&update, own().as_number, somebody_else) else {
        panic!("changes")
    };
    assert!(matches!(
        changes.as_slice(),
        [Change::Evpn { reach: None, .. }]
    ));
}
