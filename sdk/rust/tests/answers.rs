#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use std::error::Error as _;

use fake::{Fake, failure, lock, placed};
use prost::Message;
use tonic::Code;
use virtax::{Error, Invalid, Limited, Transport};
use virtax_client::api;
use virtax_cluster_proto as c;
use virtax_machine::proto as model;

fn broken(error: &Error, field: &str, value: u32) {
    assert!(
        matches!(error, Error::Transport(Transport::Broken { .. })),
        "{error:?}"
    );
    let source = error.source().expect("it says what is wrong").to_string();
    assert_eq!(
        source,
        format!("the answer holds {value} as {field}, which is no port")
    );
}

#[tokio::test]
async fn an_answer_with_a_port_past_65535_fails_the_call_and_is_never_cut() {
    let (fake, client) = Fake::start().await;

    let range = |from, to| c::Range {
        name: "public".into(),
        only: vec![model::PortRange { from, to }],
        ..Default::default()
    };
    fake.answer("Range.Get", &range(30000, 65536));
    broken(
        &client.ranges().get("public").await.unwrap_err(),
        "only.to",
        65536,
    );
    fake.answer(
        "Range.List",
        &api::range::ListAnswer {
            ranges: vec![range(30000, 32767), range(70000, 70001)],
        },
    );
    broken(
        &client.ranges().list().await.unwrap_err(),
        "only.from",
        70000,
    );
    fake.answer("Range.Get", &range(1, 65535));
    let whole = client.ranges().get("public").await.unwrap();
    assert_eq!(whole.only, vec![virtax::Ports::Span(1, 65535)]);

    let port = |port, to| c::PublicPort {
        id: "prt_1".into(),
        port,
        to: Some(c::Target {
            machine: "mch_1".into(),
            net: "main".into(),
            port: to,
        }),
        ..Default::default()
    };
    fake.answer("Port.Get", &port(65536, 80));
    broken(
        &client.ports().get("prt_1").await.unwrap_err(),
        "port",
        65536,
    );
    fake.answer("Port.Get", &port(443, 1 << 20));
    broken(
        &client.ports().get("prt_1").await.unwrap_err(),
        "to.port",
        1 << 20,
    );
    fake.answer(
        "Port.List",
        &api::port::ListAnswer {
            ports: vec![port(443, 80), port(u32::MAX, 80)],
        },
    );
    broken(&client.ports().list().await.unwrap_err(), "port", u32::MAX);
    fake.answer("Port.Get", &port(65535, 65535));
    let whole = client.ports().get("prt_1").await.unwrap();
    assert_eq!((whole.port, whole.to.unwrap().port), (65535, 65535));

    let host = |port| c::Host {
        id: "hst_1".into(),
        hostname: "www.example.org".into(),
        to: Some(c::HostTarget {
            machine: "mch_1".into(),
            port,
        }),
        ..Default::default()
    };
    fake.answer("Host.Get", &host(65536));
    broken(
        &client.hosts().get("hst_1").await.unwrap_err(),
        "to.port",
        65536,
    );
    fake.answer(
        "Host.List",
        &api::host::ListAnswer {
            hosts: vec![host(80), host(100_000)],
        },
    );
    broken(
        &client.hosts().list().await.unwrap_err(),
        "to.port",
        100_000,
    );
    fake.answer("Host.Get", &host(65535));
    assert_eq!(
        client.hosts().get("hst_1").await.unwrap().to.unwrap().port,
        65535
    );
}

fn with_rule(id: &str, ports: Vec<model::port_or_range::PortOrRange>) -> c::Placed {
    let mut machine = placed(id, model::Phase::Running);
    for device in &mut machine.shape.as_mut().unwrap().devices {
        if let Some(model::device::Kind::Net(net)) = &mut device.kind {
            net.egress = Some(model::Egress {
                egress: Some(model::egress::Egress::Rules(model::Rules {
                    rules: vec![model::Rule {
                        action: model::rule::Action::Allow.into(),
                        to: "10.0.0.0/8".into(),
                        protocol: Some(model::rule::Protocol::Tcp.into()),
                        ports: ports
                            .iter()
                            .cloned()
                            .map(|ports| model::PortOrRange {
                                port_or_range: Some(ports),
                            })
                            .collect(),
                    }],
                })),
            });
        }
    }
    machine
}

#[tokio::test]
async fn an_egress_rule_read_back_is_never_narrowed_to_fewer_ports_or_widened_to_every_port() {
    use model::port_or_range::PortOrRange::{Port, Ports};
    let (fake, client) = Fake::start().await;
    let span = |from, to| Ports(model::PortRange { from, to });
    for (ports, field, value) in [
        (vec![Port(443), Port(70000)], "rules.ports", 70000),
        (vec![Port(70000)], "rules.ports", 70000),
        (vec![span(8000, 65536)], "rules.ports.to", 65536),
        (vec![span(65536, 65537)], "rules.ports.from", 65536),
    ] {
        fake.state.put(with_rule("mch_1", ports));
        broken(
            &client.machines().get("mch_1").await.unwrap_err(),
            field,
            value,
        );
        broken(&client.machines().list().await.unwrap_err(), field, value);
        let point = model::Point {
            id: "pnt_1".into(),
            of: "mch_1".into(),
            ready: true,
            shape: with_rule("mch_1", Vec::new()).shape.map(|mut shape| {
                shape.devices = with_rule("mch_1", vec![Port(value)]).shape.unwrap().devices;
                shape
            }),
            ..Default::default()
        };
        lock(&fake.state.points).insert("pnt_1".into(), point);
        assert!(matches!(
            client.points().get("pnt_1").await.unwrap_err(),
            Error::Transport(Transport::Broken { .. })
        ));
    }
    fake.state
        .put(with_rule("mch_1", vec![Port(65535), span(1, 65535)]));
    let machine = client.machines().get("mch_1").await.unwrap();
    let rules = machine
        .shape
        .devices
        .iter()
        .find_map(|device| match device {
            virtax::Device::Net(net) => Some(net.egress.clone()),
            virtax::Device::Block(_) => None,
        })
        .unwrap();
    let virtax::Egress::Rules(rules) = rules else {
        panic!("{rules:?}")
    };
    assert_eq!(
        rules[0].ports,
        vec![virtax::Ports::One(65535), virtax::Ports::Span(1, 65535)]
    );
}

#[tokio::test]
async fn over_limit_says_which_limit_and_one_this_sdk_does_not_know_comes_untyped_with_controls_words()
 {
    let (fake, client) = Fake::start().await;
    let sentence =
        "a name, a label or a tag is longer than it may be, or there are too many of something";
    let over = |what: i32| {
        failure(
            Code::InvalidArgument,
            sentence,
            "virtax.machine.OverLimit",
            model::OverLimit { what }.encode_to_vec(),
        )
    };
    fake.state.put(placed("mch_1", model::Phase::Running));
    fake.fail("Machine.Names", over(model::over_limit::What::Names.into()));
    let names = client
        .machine("mch_1")
        .names("main", (0..17).map(|at| format!("n{at}.internal")))
        .await
        .unwrap_err();
    assert!(
        matches!(
            names,
            Error::Invalid(Invalid::OverLimit {
                what: Limited::Names,
                ..
            })
        ),
        "{names:?}"
    );
    fake.fail("Machine.Names", over(99));
    let unknown = client
        .machine("mch_1")
        .names("main", ["a.internal"])
        .await
        .unwrap_err();
    assert!(
        matches!(&unknown, Error::Invalid(Invalid::Other { name, reason })
            if name == "virtax.machine.OverLimit" && reason == sentence),
        "{unknown:?}"
    );
}

#[tokio::test]
async fn a_time_before_1970_reads_back_as_that_time() {
    use std::time::{Duration, SystemTime};
    let (fake, client) = Fake::start().await;
    let epoch = SystemTime::UNIX_EPOCH;
    for (seconds, nanos, read) in [
        (-1, 999_000_000, epoch.checked_sub(Duration::from_millis(1))),
        (-1, 0, epoch.checked_sub(Duration::from_secs(1))),
        (
            -2_208_988_800,
            1_000_000,
            epoch
                .checked_sub(Duration::from_secs(2_208_988_800))
                .and_then(|at| at.checked_add(Duration::from_millis(1))),
        ),
        (0, 0, Some(epoch)),
        (
            1_796_990_400,
            250_000_000,
            epoch.checked_add(Duration::new(1_796_990_400, 250_000_000)),
        ),
        (
            -62_135_596_800,
            0,
            epoch.checked_sub(Duration::from_secs(62_135_596_800)),
        ),
        (
            253_402_300_799,
            999_999_999,
            epoch.checked_add(Duration::new(253_402_300_799, 999_999_999)),
        ),
        (
            i64::MIN,
            0,
            epoch.checked_sub(Duration::from_secs(i64::MIN.unsigned_abs())),
        ),
        (
            i64::MIN,
            999_999_999,
            epoch
                .checked_sub(Duration::from_secs(i64::MIN.unsigned_abs()))
                .and_then(|at| at.checked_add(Duration::from_nanos(999_999_999))),
        ),
        (
            i64::MAX,
            0,
            epoch.checked_add(Duration::from_secs(u64::try_from(i64::MAX).unwrap())),
        ),
        (-1, -1, None),
        (0, 1_000_000_000, None),
        (0, i32::MIN, None),
    ] {
        fake.answer(
            "Host.Get",
            &c::Host {
                id: "hst_1".into(),
                made: Some(prost_types::Timestamp { seconds, nanos }),
                ..Default::default()
            },
        );
        let host = client.hosts().get("hst_1").await.unwrap();
        assert_eq!(host.made, read, "{seconds} s and {nanos} ns");
        // Windows' SystemTime begins in 1601: a whole timestamp before it is no time there.
        if !cfg!(windows) || read.is_some() {
            assert_eq!(
                read.is_some(),
                (0..1_000_000_000).contains(&nanos),
                "every whole timestamp is a time: {seconds} s and {nanos} ns"
            );
        }
    }
}
