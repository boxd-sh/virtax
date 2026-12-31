use std::num::NonZeroU32;
use std::time::Duration;

use crate::codec::{EvpnRoute, Message, MpReach, MpUnreach};
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;
use crate::config::{AsNumber, EndpointAddress, Node, Value, Written};
use crate::reconcile::Gate;
use crate::session::Agreed;
use crate::testing::Fake;
use crate::wire::{RouterAddress, Targets};

type Speaker = Core<
    Fake<Ipv4Net, crate::rib::Hops>,
    Fake<(Vni, Ipv4Net), BTreeSet<crate::rib::Reaching>>,
    Fake<Ipv4Addr, ()>,
>;

struct Bench {
    core: Speaker,
    up1: UnboundedReceiver<Carried>,
    _up2: UnboundedReceiver<Carried>,
    _dir: tempfile::TempDir,
    record: PathBuf,
}

fn config() -> EvpnConfig {
    Written {
        as_number: Some(Value::Number(65012)),
        endpoint: Some(Value::Text("10.255.0.12".to_owned())),
        links: vec!["up1".to_owned(), "up2".to_owned()],
    }
    .read(Node {
        address: None,
        machines: virtax_fabric_endpoint::Block::parse("10.64.0.0/10").expect("a block"),
    })
    .expect("an endpoint")
}

fn own() -> Own {
    Own {
        as_number: AsNumber::new(NonZeroU32::new(65012).expect("not zero")),
        endpoint: EndpointAddress::new(Ipv4Addr::new(10, 255, 0, 12)).expect("an endpoint"),
        router: RouterAddress::new([2, 0, 10, 255, 0, 12]),
    }
}

fn states() -> BTreeMap<Link, (u32, bool)> {
    BTreeMap::from([(Link::new("up1"), (4, true)), (Link::new("up2"), (5, true))])
}

fn bench() -> Bench {
    bench_after(|_| {})
}

fn bench_after(before: impl FnOnce(&std::path::Path)) -> Bench {
    let dir = tempfile::tempdir().expect("a directory");
    let record = dir.path().join("speaker.json");
    before(&record);
    let (to_up1, up1) = mpsc::unbounded_channel();
    let (to_up2, up2) = mpsc::unbounded_channel();
    let carried = BTreeMap::from([(Link::new("up1"), to_up1), (Link::new("up2"), to_up2)]);
    let reconciler = Reconciler::new(
        Fake::default(),
        Fake::default(),
        Fake::<Ipv4Addr, ()>::default(),
    )
    .expect("read back");
    let core = Core::new(
        &config(),
        own(),
        carried,
        Record::load(record.clone()),
        reconciler,
        Gate::Open,
        &states(),
    );
    Bench {
        core,
        up1,
        _up2: up2,
        _dir: dir,
        record,
    }
}

fn connected(network: &str, vni: u32, range: &str, nets: &[&str]) -> Connected {
    Connected {
        network: NetworkId::new(network),
        vni: Vni::new(vni).expect("a VNI"),
        import: BTreeSet::from([format!("65100:{vni}").parse().expect("a target")]),
        export: Targets::new(BTreeSet::from([format!("65100:{vni}")
            .parse()
            .expect("a target")]))
        .expect("few targets"),
        range: range.parse().expect("a block"),
        nets: nets
            .iter()
            .map(|net| net.parse().expect("an address"))
            .collect(),
    }
}

/// The session on up1 comes up, its check passing at once, as a link's does
/// where BFD does not run.
fn up(bench: &mut Bench) {
    session_up(bench);
    bench.core.link(&Link::new("up1"), LinkEvent::Passes(true));
}

/// The session on up1 comes up, its check not yet said.
fn session_up(bench: &mut Bench) {
    let agreed = Agreed {
        peer_as: AsNumber::new(NonZeroU32::new(65201).expect("not zero")),
        peer_id: Ipv4Addr::new(10, 255, 1, 1),
        hold: Duration::from_secs(9),
        peer_restart: None,
    };
    bench.core.link(
        &Link::new("up1"),
        LinkEvent::Up {
            agreed,
            own: "fe80::1".parse().expect("an address"),
            index: 4,
        },
    );
}

fn drain(receiver: &mut UnboundedReceiver<Carried>) -> Vec<(Vec<Message>, bool)> {
    let mut sent = Vec::new();
    while let Ok(Carried::Send(messages, ack)) = receiver.try_recv() {
        let acknowledged = ack.is_some();
        if let Some(ack) = ack {
            let _ = ack.send(());
        }
        sent.push((messages, acknowledged));
    }
    sent
}

fn evpn_blocks(messages: &[Message]) -> (Vec<Ipv4Net>, Vec<Ipv4Net>) {
    let block_of = |route: &EvpnRoute| match route {
        EvpnRoute::Prefix(prefix) => Some(prefix.block),
        EvpnRoute::Host(_) | EvpnRoute::Other { .. } => None,
    };
    let (mut announced, mut withdrawn) = (Vec::new(), Vec::new());
    for message in messages {
        let Message::Update(update) = message else {
            continue;
        };
        if let Some(MpReach::Evpn { routes, .. }) = &update.reach {
            announced.extend(routes.iter().filter_map(block_of));
        }
        if let Some(MpUnreach::Evpn(routes)) = &update.unreach {
            withdrawn.extend(routes.iter().filter_map(block_of));
        }
    }
    announced.sort();
    withdrawn.sort();
    (announced, withdrawn)
}

fn blocks(texts: &[&str]) -> Vec<Ipv4Net> {
    let mut blocks: Vec<Ipv4Net> = texts
        .iter()
        .map(|text| text.parse().expect("a block"))
        .collect();
    blocks.sort();
    blocks
}

#[tokio::test]
async fn a_session_that_comes_up_is_told_everything_and_that_it_is_all() {
    let mut bench = bench();
    let (answer, _) = oneshot::channel();
    bench.core.request(Request::Connect(
        connected("net-a", 1001, "10.50.8.0/24", &["10.50.8.20"]),
        answer,
    ));
    up(&mut bench);
    let sent = drain(&mut bench.up1);
    let [(messages, false)] = sent.as_slice() else {
        panic!("one send, unacknowledged: {sent:?}")
    };
    assert_eq!(
        evpn_blocks(messages).0,
        blocks(&["10.50.8.0/24", "10.50.8.20/32"])
    );
    assert_eq!(
        messages.last(),
        Some(&end_of_rib(Family::Evpn)),
        "End-of-RIB for both families last"
    );
    assert_eq!(messages[messages.len() - 2], end_of_rib(Family::Ipv4));
}

#[tokio::test]
async fn holding_the_first_net_announces_it_and_the_range_and_answers_once_sent() {
    let mut bench = bench();
    let (answer, _) = oneshot::channel();
    bench.core.request(Request::Connect(
        connected("net-a", 1001, "10.50.8.0/24", &[]),
        answer,
    ));
    up(&mut bench);
    drain(&mut bench.up1);
    let (answer, answered) = oneshot::channel();
    let Pending {
        sent: waiting,
        answer: reply,
    } = bench
        .core
        .request(Request::Hold(
            NetworkId::new("net-a"),
            Ipv4Addr::new(10, 50, 8, 20),
            answer,
        ))
        .expect("an answer that waits");
    assert_eq!(waiting.len(), 1, "one session up");
    let sent = drain(&mut bench.up1);
    let [(messages, true)] = sent.as_slice() else {
        panic!("one acknowledged send: {sent:?}")
    };
    assert_eq!(
        evpn_blocks(messages),
        (blocks(&["10.50.8.0/24", "10.50.8.20/32"]), vec![])
    );
    for one in waiting {
        one.await.expect("sent");
    }
    reply();
    assert_eq!(
        answered.await.expect("answered"),
        Ok(Ipv4Addr::new(10, 50, 8, 20))
    );
}

#[tokio::test]
async fn with_no_session_up_a_hold_is_answered_at_once() {
    let mut bench = bench();
    let (answer, _) = oneshot::channel();
    bench.core.request(Request::Connect(
        connected("net-a", 1001, "10.50.8.0/24", &[]),
        answer,
    ));
    let (answer, _) = oneshot::channel();
    let Pending { sent: waiting, .. } = bench
        .core
        .request(Request::Hold(
            NetworkId::new("net-a"),
            Ipv4Addr::new(10, 50, 8, 20),
            answer,
        ))
        .expect("an answer");
    assert!(waiting.is_empty());
}

#[tokio::test]
async fn releasing_the_last_net_withdraws_it_and_the_range() {
    let mut bench = bench();
    let (answer, _) = oneshot::channel();
    bench.core.request(Request::Connect(
        connected("net-a", 1001, "10.50.8.0/24", &["10.50.8.20"]),
        answer,
    ));
    up(&mut bench);
    drain(&mut bench.up1);
    let (answer, _) = oneshot::channel();
    bench.core.request(Request::Release(
        NetworkId::new("net-a"),
        Ipv4Addr::new(10, 50, 8, 20),
        answer,
    ));
    let sent = drain(&mut bench.up1);
    assert_eq!(
        evpn_blocks(&sent[0].0),
        (vec![], blocks(&["10.50.8.0/24", "10.50.8.20/32"]))
    );
}

#[tokio::test]
async fn knowing_withdraws_only_what_is_forgotten() {
    let mut bench = bench();
    for (network, vni, range, net) in [
        ("net-a", 1001, "10.50.8.0/24", "10.50.8.20"),
        ("net-b", 1002, "10.60.8.0/24", "10.60.8.5"),
    ] {
        let (answer, _) = oneshot::channel();
        bench.core.request(Request::Connect(
            connected(network, vni, range, &[net]),
            answer,
        ));
    }
    up(&mut bench);
    drain(&mut bench.up1);
    let (answer, _) = oneshot::channel();
    bench.core.request(Request::Know(
        vec![connected("net-a", 1001, "10.50.8.0/24", &["10.50.8.20"])],
        answer,
    ));
    let sent = drain(&mut bench.up1);
    assert_eq!(
        evpn_blocks(&sent[0].0),
        (vec![], blocks(&["10.60.8.0/24", "10.60.8.5/32"])),
        "only net-b's"
    );
}

#[tokio::test]
async fn each_network_keeps_its_mark_across_a_restart() {
    let mut bench = bench();
    for network in ["net-a", "net-b"] {
        let (answer, _) = oneshot::channel();
        bench.core.request(Request::Connect(
            connected(network, 1001, "10.50.8.0/24", &[]),
            answer,
        ));
    }
    let before = Record::load(bench.record.clone());
    let marks: Vec<Mark> = before.networks.values().map(|(mark, _)| *mark).collect();
    assert_eq!(marks, [Mark::new(1), Mark::new(2)]);
    let (answer, _) = oneshot::channel();
    bench
        .core
        .request(Request::Disconnect(NetworkId::new("net-a"), answer));
    let (answer, _) = oneshot::channel();
    bench.core.request(Request::Connect(
        connected("net-c", 1003, "10.70.8.0/24", &[]),
        answer,
    ));
    let after = Record::load(bench.record.clone());
    assert_eq!(
        after.networks[&NetworkId::new("net-b")].0,
        Mark::new(2),
        "net-b keeps its mark"
    );
    assert_eq!(
        after.networks[&NetworkId::new("net-c")].0,
        Mark::new(1),
        "a freed mark is given again"
    );
}

#[tokio::test]
async fn a_network_the_speaker_was_not_told_of_is_said_so() {
    let mut bench = bench();
    let (answer, answered) = oneshot::channel();
    bench
        .core
        .request(Request::Disconnect(NetworkId::new("net-x"), answer));
    assert_eq!(
        answered.await.expect("answered"),
        Err(Refused::NotTold(NetworkId::new("net-x")))
    );
    let (answer, answered) = oneshot::channel();
    assert!(
        bench
            .core
            .request(Request::Hold(
                NetworkId::new("net-x"),
                Ipv4Addr::new(10, 0, 0, 1),
                answer
            ))
            .is_none()
    );
    assert_eq!(
        answered.await.expect("answered"),
        Err(Refused::NotTold(NetworkId::new("net-x")))
    );
}

#[tokio::test]
async fn seen_says_each_link_and_what_each_network_learned_and_announces() {
    let mut bench = bench();
    let (answer, _) = oneshot::channel();
    bench.core.request(Request::Connect(
        connected("net-a", 1001, "10.50.8.0/24", &["10.50.8.20", "10.50.8.21"]),
        answer,
    ));
    up(&mut bench);
    let reach = crate::wire::Reach {
        block: "10.60.1.0/24".parse().expect("a block"),
        vni: Vni::new(1001).expect("a VNI"),
        endpoint: Ipv4Addr::new(10, 255, 0, 1),
        router: RouterAddress::new([2, 0, 0, 0, 0, 1]),
        targets: BTreeSet::from(["65100:1001".parse().expect("a target")]),
    };
    let key = crate::wire::EvpnKey::Prefix {
        distinguisher: crate::wire::Distinguisher::Ipv4 {
            address: Ipv4Addr::new(10, 255, 0, 1),
            number: 2,
        },
        tag: 0,
        block: reach.block,
    };
    bench.core.link(
        &Link::new("up1"),
        LinkEvent::Heard(crate::wire::Heard::Changes(vec![
            crate::wire::Change::Evpn {
                key,
                reach: Some(reach),
            },
        ])),
    );
    let seen = bench.core.seen();
    let links: Vec<(Link, bool, usize)> = seen
        .links
        .iter()
        .map(|state| (state.link.clone(), state.up, state.passed_over))
        .collect();
    assert_eq!(
        links,
        [(Link::new("up1"), true, 0), (Link::new("up2"), false, 0)]
    );
    assert_eq!(seen.connected, [(NetworkId::new("net-a"), 1, 3)]);
}

#[tokio::test]
async fn a_check_that_does_not_pass_takes_the_link_out_and_one_that_passes_puts_it_back() {
    let table = Fake::default();
    let dir = tempfile::tempdir().expect("a directory");
    let (to_up1, _up1) = mpsc::unbounded_channel();
    let (to_up2, _up2) = mpsc::unbounded_channel();
    let carried = BTreeMap::from([(Link::new("up1"), to_up1), (Link::new("up2"), to_up2)]);
    let reconciler = Reconciler::new(
        table.clone(),
        Fake::default(),
        Fake::<Ipv4Addr, ()>::default(),
    )
    .expect("read back");
    let mut bench = Bench {
        core: Core::new(
            &config(),
            own(),
            carried,
            Record::load(dir.path().join("speaker.json")),
            reconciler,
            Gate::Open,
            &states(),
        ),
        up1: mpsc::unbounded_channel().1,
        _up2: mpsc::unbounded_channel().1,
        _dir: dir,
        record: std::path::PathBuf::new(),
    };
    up(&mut bench);
    let up1 = Link::new("up1");
    let far: Ipv4Net = "10.255.0.1/32".parse().expect("a block");
    bench.core.link(
        &up1,
        LinkEvent::Heard(crate::wire::Heard::Changes(vec![
            crate::wire::Change::Endpoint {
                block: far,
                way: Some(crate::wire::Way {
                    next_hop: "fe80::9".parse().expect("an address"),
                    path_length: 1,
                }),
            },
        ])),
    );
    assert!(table.held.borrow().contains_key(&far), "the way is kept");
    bench.core.link(&up1, LinkEvent::Passes(false));
    assert!(
        !table.held.borrow().contains_key(&far),
        "a check that does not pass takes it out"
    );
    bench.core.link(&up1, LinkEvent::Passes(true));
    assert!(
        table.held.borrow().contains_key(&far),
        "and one that passes puts it back"
    );
}

#[tokio::test]
async fn a_route_the_kernel_dropped_is_put_back_after_a_link_event() {
    let table = Fake::default();
    let dir = tempfile::tempdir().expect("a directory");
    let (to_up1, _up1) = mpsc::unbounded_channel();
    let carried = BTreeMap::from([(Link::new("up1"), to_up1)]);
    let reconciler = Reconciler::new(
        table.clone(),
        Fake::default(),
        Fake::<Ipv4Addr, ()>::default(),
    )
    .expect("read back");
    let mut bench = Bench {
        core: Core::new(
            &config(),
            own(),
            carried,
            Record::load(dir.path().join("speaker.json")),
            reconciler,
            Gate::Open,
            &states(),
        ),
        up1: mpsc::unbounded_channel().1,
        _up2: mpsc::unbounded_channel().1,
        _dir: dir,
        record: std::path::PathBuf::new(),
    };
    up(&mut bench);
    let up1 = Link::new("up1");
    let far: Ipv4Net = "10.255.0.1/32".parse().expect("a block");
    bench.core.link(
        &up1,
        LinkEvent::Heard(crate::wire::Heard::Changes(vec![
            crate::wire::Change::Endpoint {
                block: far,
                way: Some(crate::wire::Way {
                    next_hop: "fe80::9".parse().expect("an address"),
                    path_length: 1,
                }),
            },
        ])),
    );
    table.held.borrow_mut().clear();
    bench.core.reconcile();
    assert!(
        !table.held.borrow().contains_key(&far),
        "not read again yet"
    );
    bench.core.link(&up1, LinkEvent::Carrier(true));
    assert!(
        table.held.borrow().contains_key(&far),
        "read again and put back"
    );
}

#[tokio::test]
async fn a_summary_the_switch_tells_is_said_in_what_the_speaker_sees() {
    let mut bench = bench();
    up(&mut bench);
    bench.core.link(
        &Link::new("up1"),
        LinkEvent::Heard(crate::wire::Heard::Changes(vec![
            crate::wire::Change::Endpoint {
                block: "10.255.0.0/24".parse().expect("a block"),
                way: Some(crate::wire::Way {
                    next_hop: "fe80::9".parse().expect("an address"),
                    path_length: 1,
                }),
            },
        ])),
    );
    assert_eq!(bench.core.seen().links[0].passed_over, 1);
}

fn is_evpn_end(message: &Message) -> bool {
    *message == end_of_rib(Family::Evpn)
}

fn sent_evpn_end(sent: &[(Vec<Message>, bool)]) -> bool {
    sent.iter()
        .any(|(messages, _)| messages.iter().any(is_evpn_end))
}

#[tokio::test(start_paused = true)]
async fn a_record_that_cannot_be_read_is_set_aside_and_holds_the_evpn_end_until_know() {
    for damage in [
        &b"{ not json"[..],
        &br#"{"announced": ["10.50.8.0/24"]}"#[..],
    ] {
        let mut bench = bench_after(|record| {
            std::fs::write(record, damage).expect("written");
        });
        assert_eq!(bench.core.record.found(), Found::SetAside);
        let aside = std::fs::read_dir(bench.record.parent().expect("a directory"))
            .expect("listed")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().contains("set-aside"));
        assert!(aside, "kept beside, not taken as empty");
        up(&mut bench);
        let sent = drain(&mut bench.up1);
        assert!(!sent_evpn_end(&sent), "the EVPN End-of-RIB is held");
        let (answer, _) = oneshot::channel();
        bench.core.request(Request::Know(
            vec![connected("net-a", 1001, "10.50.8.0/24", &["10.50.8.20"])],
            answer,
        ));
        let sent = drain(&mut bench.up1);
        assert!(sent_evpn_end(&sent), "said once the worker's know came");
        let (messages, _) = sent.last().expect("sent");
        assert!(
            is_evpn_end(messages.last().expect("a message")),
            "after the routes"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn the_evpn_end_held_for_a_set_aside_record_is_said_when_the_restart_time_has_passed() {
    let mut bench = bench_after(|record| {
        std::fs::write(record, b"\x00\x01").expect("written");
    });
    up(&mut bench);
    drain(&mut bench.up1);
    tokio::time::advance(Duration::from_secs(119)).await;
    bench.core.reconcile();
    assert!(!sent_evpn_end(&drain(&mut bench.up1)));
    tokio::time::advance(Duration::from_secs(2)).await;
    bench.core.reconcile();
    assert!(sent_evpn_end(&drain(&mut bench.up1)));
}

#[tokio::test]
async fn a_record_that_is_read_is_announced_with_the_evpn_end_at_once() {
    let mut first = bench();
    let (answer, _) = oneshot::channel();
    first.core.request(Request::Connect(
        connected("net-a", 1001, "10.50.8.0/24", &["10.50.8.20"]),
        answer,
    ));
    let kept = std::fs::read(&first.record).expect("recorded");
    let mut bench = bench_after(|record| std::fs::write(record, &kept).expect("written"));
    assert_eq!(bench.core.record.found(), Found::Read);
    up(&mut bench);
    let sent = drain(&mut bench.up1);
    assert!(sent_evpn_end(&sent));
    assert_eq!(
        evpn_blocks(&sent[0].0).0,
        blocks(&["10.50.8.0/24", "10.50.8.20/32"])
    );
}

#[tokio::test]
async fn a_change_of_targets_announces_again_and_withdraws_nothing() {
    let mut bench = bench();
    let (answer, _) = oneshot::channel();
    bench.core.request(Request::Connect(
        connected("net-a", 1001, "10.50.8.0/24", &["10.50.8.20"]),
        answer,
    ));
    up(&mut bench);
    drain(&mut bench.up1);
    let mut changed = connected("net-a", 1001, "10.50.8.0/24", &["10.50.8.20"]);
    changed.export =
        Targets::new(BTreeSet::from(["65100:7".parse().expect("a target")])).expect("few targets");
    let (answer, _) = oneshot::channel();
    bench.core.request(Request::Connect(changed, answer));
    let sent = drain(&mut bench.up1);
    assert_eq!(
        evpn_blocks(&sent[0].0),
        (blocks(&["10.50.8.0/24", "10.50.8.20/32"]), vec![]),
        "announced again under the new targets, which replaces"
    );
}

#[tokio::test]
async fn knowing_no_network_withdraws_everything() {
    let mut bench = bench();
    let (answer, _) = oneshot::channel();
    bench.core.request(Request::Connect(
        connected("net-a", 1001, "10.50.8.0/24", &["10.50.8.20"]),
        answer,
    ));
    up(&mut bench);
    drain(&mut bench.up1);
    let (answer, _) = oneshot::channel();
    bench.core.request(Request::Know(vec![], answer));
    let sent = drain(&mut bench.up1);
    assert_eq!(
        evpn_blocks(&sent[0].0),
        (vec![], blocks(&["10.50.8.0/24", "10.50.8.20/32"]))
    );
}

#[tokio::test]
async fn a_record_that_cannot_be_written_changes_nothing_and_a_restart_reads_what_was_announced() {
    use std::os::unix::fs::PermissionsExt;
    if crate::testing::as_root() {
        eprintln!(
            "a_record_that_cannot_be_written_changes_nothing_and_a_restart_reads_what_was_announced skipped: root writes into a read-only directory"
        );
        return;
    }
    let mut bench = bench();
    both_up(&mut bench, false);
    let (answer, _) = oneshot::channel();
    bench.core.request(Request::Connect(
        connected("net-a", 1001, "10.50.8.0/24", &[]),
        answer,
    ));
    while bench.up1.try_recv().is_ok() {}
    let kept = std::fs::read(&bench.record).expect("recorded");
    let directory = bench.record.parent().expect("a directory").to_owned();
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o500))
        .expect("made read-only");
    let (answer, mut answered) = oneshot::channel();
    let pending = bench.core.request(Request::Connect(
        connected("net-b", 1002, "10.60.8.0/24", &[]),
        answer,
    ));
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))
        .expect("made writable again");
    assert!(pending.is_none(), "nothing waits to be sent");
    assert!(
        matches!(answered.try_recv(), Ok(Err(Refused::NotRecorded(_)))),
        "the worker is answered that it was not recorded, and asks again"
    );
    assert!(bench.up1.try_recv().is_err(), "nothing is told a switch");
    let networks = |seen: Seen| -> Vec<String> {
        seen.connected
            .into_iter()
            .map(|(network, _, _)| network.to_string())
            .collect()
    };
    assert_eq!(
        networks(bench.core.seen()),
        ["net-a"],
        "the speaker is as it was"
    );
    assert_eq!(
        std::fs::read(&bench.record).expect("still there"),
        kept,
        "the record before stays whole"
    );
    let restarted =
        bench_after(|record| std::fs::write(record, &kept).expect("the record carried over"));
    assert_eq!(restarted.core.record.found(), Found::Read);
    assert_eq!(
        networks(restarted.core.seen()),
        ["net-a"],
        "a restart reads exactly what the switches were told"
    );
}

#[tokio::test]
async fn a_network_for_which_no_mark_is_left_is_not_announced() {
    let mut bench = bench();
    let template = connected("net-x", 1001, "10.50.8.0/24", &[]);
    for number in 1..=u16::MAX {
        let network = NetworkId::new(format!("net-{number}"));
        bench.core.record.networks.insert(
            network.clone(),
            (
                Mark::new(number),
                Connected {
                    network,
                    ..template.clone()
                },
            ),
        );
    }
    bench.core.record.put(connected(
        "one-too-many",
        1001,
        "10.50.8.0/24",
        &["10.50.8.20"],
    ));
    assert!(
        !bench
            .core
            .record
            .networks
            .contains_key(&NetworkId::new("one-too-many"))
    );
}

fn table_bench(gate: Gate, table: &Fake<Ipv4Net, crate::rib::Hops>) -> Bench {
    let dir = tempfile::tempdir().expect("a directory");
    let record = dir.path().join("speaker.json");
    let (to_up1, up1) = mpsc::unbounded_channel();
    let (to_up2, up2) = mpsc::unbounded_channel();
    let carried = BTreeMap::from([(Link::new("up1"), to_up1), (Link::new("up2"), to_up2)]);
    let reconciler = Reconciler::new(
        table.clone(),
        Fake::default(),
        Fake::<Ipv4Addr, ()>::default(),
    )
    .expect("read back");
    Bench {
        core: Core::new(
            &config(),
            own(),
            carried,
            Record::load(record.clone()),
            reconciler,
            gate,
            &states(),
        ),
        up1,
        _up2: up2,
        _dir: dir,
        record,
    }
}

fn agreed(restarts: bool) -> Agreed {
    Agreed {
        peer_as: AsNumber::new(NonZeroU32::new(65201).expect("not zero")),
        peer_id: Ipv4Addr::new(10, 255, 1, 1),
        hold: Duration::from_secs(9),
        peer_restart: restarts.then_some(crate::session::PeerRestart::fresh()),
    }
}

fn both_up(bench: &mut Bench, restarts: bool) {
    for (link, index) in [("up1", 4), ("up2", 5)] {
        bench.core.link(
            &Link::new(link),
            LinkEvent::Up {
                agreed: agreed(restarts),
                own: "fe80::1".parse().expect("an address"),
                index,
            },
        );
    }
}

fn far() -> Ipv4Net {
    "10.255.0.1/32".parse().expect("a block")
}

fn way_on(index: u32) -> crate::rib::Hops {
    crate::rib::Hops::from([(index, "fe80::9".parse().expect("an address"))])
}

#[tokio::test]
async fn every_apply_is_given_the_links_that_carry_now() {
    let table = Fake::default();
    table.held.borrow_mut().insert(far(), way_on(5));
    let mut bench = table_bench(
        Gate::Restarting {
            until: Instant::now() + Duration::from_secs(120),
        },
        &table,
    );
    both_up(&mut bench, true);
    bench.core.link(
        &Link::new("up1"),
        LinkEvent::Heard(crate::wire::Heard::Changes(vec![
            crate::wire::Change::Endpoint {
                block: far(),
                way: Some(crate::wire::Way {
                    next_hop: "fe80::9".parse().expect("an address"),
                    path_length: 1,
                }),
            },
        ])),
    );
    assert_eq!(table.held.borrow()[&far()], way_on(5), "held as it was");
    bench
        .core
        .link(&Link::new("up2"), LinkEvent::Carrier(false));
    assert_eq!(
        table.held.borrow()[&far()],
        way_on(4),
        "the way over the link that lost its carrier goes at once"
    );
}

#[tokio::test(start_paused = true)]
async fn the_host_is_read_again_every_ten_seconds() {
    let table = Fake::default();
    let mut bench = table_bench(Gate::Open, &table);
    both_up(&mut bench, false);
    bench.core.link(
        &Link::new("up1"),
        LinkEvent::Heard(crate::wire::Heard::Changes(vec![
            crate::wire::Change::Endpoint {
                block: far(),
                way: Some(crate::wire::Way {
                    next_hop: "fe80::9".parse().expect("an address"),
                    path_length: 1,
                }),
            },
        ])),
    );
    table.held.borrow_mut().clear();
    tokio::time::advance(Duration::from_secs(5)).await;
    bench.core.reconcile();
    assert!(
        !table.held.borrow().contains_key(&far()),
        "not yet read again"
    );
    tokio::time::advance(Duration::from_secs(6)).await;
    bench.core.reconcile();
    assert!(
        table.held.borrow().contains_key(&far()),
        "read again and put back"
    );
}

#[tokio::test]
async fn a_switch_is_waited_for_until_its_end_of_rib_with_restart_support_or_without() {
    for restarts in [true, false] {
        let mut bench = bench();
        both_up(&mut bench, restarts);
        assert!(
            !bench.core.rib.all_said(),
            "restart support {restarts}: its End-of-RIB is waited for"
        );
    }
}

fn heard(bench: &mut Bench, link: &str, heard: crate::wire::Heard) {
    bench.core.link(&Link::new(link), LinkEvent::Heard(heard));
}

#[tokio::test]
async fn after_a_restart_nothing_kept_goes_before_switches_without_restart_support_have_said_all() {
    let table = Fake::default();
    table.held.borrow_mut().insert(far(), way_on(4));
    let mut bench = table_bench(
        Gate::Restarting {
            until: Instant::now() + Duration::from_secs(120),
        },
        &table,
    );
    both_up(&mut bench, false);
    assert!(
        table.held.borrow().contains_key(&far()),
        "kept when switches without restart support come up"
    );
    let other: Ipv4Net = "10.255.0.2/32".parse().expect("a block");
    heard(
        &mut bench,
        "up1",
        crate::wire::Heard::Changes(vec![crate::wire::Change::Endpoint {
            block: other,
            way: Some(crate::wire::Way {
                next_hop: "fe80::9".parse().expect("an address"),
                path_length: 1,
            }),
        }]),
    );
    assert!(
        table.held.borrow().contains_key(&other),
        "what is heard is put at once"
    );
    assert!(
        table.held.borrow().contains_key(&far()),
        "and what was kept is not missing while the switches still tell"
    );
    for (link, family) in [
        ("up1", Family::Ipv4),
        ("up1", Family::Evpn),
        ("up2", Family::Ipv4),
    ] {
        heard(&mut bench, link, crate::wire::Heard::EndOfRib(family));
        assert!(
            table.held.borrow().contains_key(&far()),
            "kept until every link has said all: {link} {family:?}"
        );
    }
    heard(
        &mut bench,
        "up2",
        crate::wire::Heard::EndOfRib(Family::Evpn),
    );
    assert!(
        !table.held.borrow().contains_key(&far()),
        "told by no switch once all have said all: taken away"
    );
}

#[tokio::test]
async fn a_missing_record_with_routes_on_the_host_holds_the_evpn_end_until_know() {
    let table = Fake::default();
    table.held.borrow_mut().insert(far(), way_on(4));
    let mut bench = table_bench(Gate::Open, &table);
    assert_eq!(bench.core.record.found(), Found::Missing);
    up(&mut bench);
    assert!(
        !sent_evpn_end(&drain(&mut bench.up1)),
        "routes of ours on the host and no record: held as for one set aside"
    );
    let (answer, _) = oneshot::channel();
    bench.core.request(Request::Know(vec![], answer));
    assert!(sent_evpn_end(&drain(&mut bench.up1)));
}

#[tokio::test]
async fn a_missing_record_on_a_fresh_host_holds_nothing() {
    let mut bench = bench();
    up(&mut bench);
    assert!(sent_evpn_end(&drain(&mut bench.up1)));
}

#[test]
fn two_records_set_aside_at_once_never_share_a_name() {
    let dir = tempfile::tempdir().expect("a directory");
    let record = dir.path().join("speaker.json");
    for _ in 0..2 {
        std::fs::write(&record, b"{").expect("written");
        let _ = Record::load(record.clone());
    }
    let aside = std::fs::read_dir(dir.path())
        .expect("listed")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().contains("set-aside"))
        .count();
    assert_eq!(aside, 2);
}

#[tokio::test]
async fn an_address_outside_its_networks_range_is_refused_and_not_announced() {
    let mut bench = bench();
    both_up(&mut bench, false);
    let (answer, _) = oneshot::channel();
    bench.core.request(Request::Connect(
        connected("net-a", 1001, "10.50.8.0/24", &[]),
        answer,
    ));
    drain(&mut bench.up1);
    let (answer, mut answered) = oneshot::channel();
    let pending = bench.core.request(Request::Hold(
        NetworkId::new("net-a"),
        "10.60.8.5".parse().expect("an address"),
        answer,
    ));
    assert!(pending.is_none());
    assert!(matches!(
        answered.try_recv(),
        Ok(Err(Refused::OutsideRange { .. }))
    ));
    assert!(drain(&mut bench.up1).is_empty(), "nothing is told a switch");
}

#[tokio::test(start_paused = true)]
async fn seen_says_how_long_each_session_has_held_without_a_break() {
    let mut bench = bench();
    let held = |bench: &Bench| -> Vec<(String, Option<u64>)> {
        bench
            .core
            .seen()
            .links
            .into_iter()
            .map(|state| {
                (
                    state.link.to_string(),
                    state.held.map(|held| held.as_secs()),
                )
            })
            .collect()
    };
    let up = |bench: &mut Bench, link: &str, index: u32| {
        bench.core.link(
            &Link::new(link),
            LinkEvent::Up {
                agreed: agreed(false),
                own: "fe80::1".parse().expect("an address"),
                index,
            },
        );
    };
    up(&mut bench, "up1", 4);
    tokio::time::advance(Duration::from_secs(12)).await;
    assert_eq!(
        held(&bench),
        [("up1".to_owned(), Some(12)), ("up2".to_owned(), None)],
        "held while up; nothing for a link whose session is not"
    );
    bench.core.link(
        &Link::new("up1"),
        LinkEvent::Down(crate::session::Ended::Closed),
    );
    assert_eq!(held(&bench)[0], ("up1".to_owned(), None), "a break ends it");
    up(&mut bench, "up1", 4);
    tokio::time::advance(Duration::from_secs(3)).await;
    assert_eq!(
        held(&bench)[0],
        ("up1".to_owned(), Some(3)),
        "and it counts anew"
    );
}

#[tokio::test]
async fn a_record_renamed_whose_directory_cannot_be_synced_is_recorded_and_said_so() {
    use std::os::unix::fs::PermissionsExt;
    if crate::testing::as_root() {
        eprintln!(
            "a_record_renamed_whose_directory_cannot_be_synced_is_recorded_and_said_so skipped: root reads any directory"
        );
        return;
    }
    let mut bench = bench();
    let directory = bench.record.parent().expect("a directory").to_owned();
    // Written into and renamed in, but not opened to be synced.
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o300))
        .expect("made unreadable");
    let (answer, mut answered) = oneshot::channel();
    let pending = bench.core.request(Request::Connect(
        connected("net-a", 1001, "10.50.8.0/24", &[]),
        answer,
    ));
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))
        .expect("made readable again");
    if let Some(pending) = pending {
        (pending.answer)();
    }
    assert!(
        matches!(answered.try_recv(), Ok(Ok(_))),
        "the answer is that it was recorded"
    );
    let kept = std::fs::read(&bench.record).expect("the record");
    let restarted = bench_after(|record| std::fs::write(record, &kept).expect("carried over"));
    let networks: Vec<String> = restarted
        .core
        .seen()
        .connected
        .into_iter()
        .map(|(network, _, _)| network.to_string())
        .collect();
    assert_eq!(networks, ["net-a"], "and a restart reads it so");
}

#[tokio::test(start_paused = true)]
async fn a_flap_between_two_looks_starts_the_count_anew() {
    let mut bench = bench();
    let up = |bench: &mut Bench| {
        bench.core.link(
            &Link::new("up1"),
            LinkEvent::Up {
                agreed: agreed(false),
                own: "fe80::1".parse().expect("an address"),
                index: 4,
            },
        );
    };
    let held = |bench: &Bench| bench.core.seen().links[0].held.map(|held| held.as_secs());
    up(&mut bench);
    tokio::time::advance(Duration::from_secs(30)).await;
    assert_eq!(held(&bench), Some(30));
    // Down and up again, faster than anyone looks.
    bench.core.link(
        &Link::new("up1"),
        LinkEvent::Down(crate::session::Ended::Closed),
    );
    tokio::time::advance(Duration::from_millis(200)).await;
    up(&mut bench);
    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(
        held(&bench),
        Some(2),
        "held since the flap, not since the first up: a worker starting now does not take it as up at once"
    );
    // A session that comes up again without a Down between (a collision's winner) starts it anew too.
    up(&mut bench);
    assert_eq!(held(&bench), Some(0));
}

/// What each network learned, as it is said, is what the speaker gives the
/// learned map: a route of one of the cluster's networks on a joined routed
/// network, passed over, is not counted as learned by the other.
#[tokio::test]
async fn seen_does_not_count_a_route_passed_over_as_another_networks_own() {
    let mut bench = bench();
    for (network, vni, range, imports) in [
        ("net-a", 1001, "10.50.8.0/24", 2002),
        ("net-b", 2002, "10.60.0.0/24", 1001),
    ] {
        let mut network = connected(network, vni, range, &[]);
        network.import = BTreeSet::from([format!("65100:{imports}").parse().expect("a target")]);
        let (answer, _) = oneshot::channel();
        bench.core.request(Request::Connect(network, answer));
    }
    up(&mut bench);
    let reach = crate::wire::Reach {
        block: "10.60.0.9/32".parse().expect("a block"),
        vni: Vni::new(2002).expect("a VNI"),
        endpoint: Ipv4Addr::new(10, 255, 0, 1),
        router: RouterAddress::new([2, 0, 0, 0, 0, 1]),
        targets: BTreeSet::from(["65100:2002".parse().expect("a target")]),
    };
    let key = crate::wire::EvpnKey::Prefix {
        distinguisher: crate::wire::Distinguisher::Ipv4 {
            address: Ipv4Addr::new(10, 255, 0, 1),
            number: 2,
        },
        tag: 0,
        block: reach.block,
    };
    bench.core.link(
        &Link::new("up1"),
        LinkEvent::Heard(crate::wire::Heard::Changes(vec![
            crate::wire::Change::Evpn {
                key,
                reach: Some(reach),
            },
        ])),
    );
    let learned: Vec<(NetworkId, usize)> = bench
        .core
        .seen()
        .connected
        .into_iter()
        .map(|(network, learned, _)| (network, learned))
        .collect();
    assert_eq!(
        learned,
        [(NetworkId::new("net-a"), 0), (NetworkId::new("net-b"), 0)]
    );
}

/// A link whose check failed, and whose switch comes back without BFD,
/// carries the same routes again once its new session has waited for BFD in
/// vain; one whose switch says its BFD is administratively down, or where
/// the host cannot run BFD, carries them too. Driven through BFD's own state
/// machine and the session's check as the link's task drives them.
#[tokio::test]
async fn a_session_after_a_failed_check_carries_the_same_route_again() {
    use crate::bfd::{Bfd, State};
    use crate::check::{Check, Checker, WAIT};
    use std::num::NonZeroU32;
    use tokio::time::Instant;
    let table = Fake::default();
    let dir = tempfile::tempdir().expect("a directory");
    let (to_up1, _up1) = mpsc::unbounded_channel();
    let (to_up2, _up2) = mpsc::unbounded_channel();
    let carried = BTreeMap::from([(Link::new("up1"), to_up1), (Link::new("up2"), to_up2)]);
    let reconciler = Reconciler::new(
        table.clone(),
        Fake::default(),
        Fake::<Ipv4Addr, ()>::default(),
    )
    .expect("read back");
    let mut bench = Bench {
        core: Core::new(
            &config(),
            own(),
            carried,
            Record::load(dir.path().join("speaker.json")),
            reconciler,
            Gate::Open,
            &states(),
        ),
        up1: mpsc::unbounded_channel().1,
        _up2: mpsc::unbounded_channel().1,
        _dir: dir,
        record: std::path::PathBuf::new(),
    };
    let up1 = Link::new("up1");
    let far: Ipv4Net = "10.255.0.1/32".parse().expect("a block");
    let told = || {
        LinkEvent::Heard(crate::wire::Heard::Changes(vec![
            crate::wire::Change::Endpoint {
                block: far,
                way: Some(crate::wire::Way {
                    next_hop: "fe80::9".parse().expect("an address"),
                    path_length: 1,
                }),
            },
        ]))
    };
    let say = |bench: &mut Bench, passes: Option<bool>| {
        if let Some(passes) = passes {
            bench
                .core
                .link(&Link::new("up1"), LinkEvent::Passes(passes));
        }
    };
    let held = || table.held.borrow().contains_key(&far);
    let now = Instant::now();
    let mut ours = Bfd::new(NonZeroU32::new(1).expect("not zero"));
    let mut switch = Bfd::new(NonZeroU32::new(9).expect("not zero"));
    let mut checker = Checker::default();

    // The session comes up and BFD with it: the route is carried.
    session_up(&mut bench);
    say(&mut bench, checker.session_up(false, true, now));
    bench.core.link(&up1, told());
    assert!(!held(), "nothing is carried before BFD is heard");
    for _ in 0..3 {
        let to_us = switch.packet();
        say(&mut bench, checker.heard(&ours, &to_us, now));
        let change = ours.received(&to_us, now);
        if let Some(change) = change {
            say(&mut bench, checker.changed(change));
        }
        let to_switch = ours.packet();
        switch.received(&to_switch, now);
    }
    assert_eq!((ours.state(), checker.check()), (State::Up, Check::Up));
    assert!(held(), "carried once BFD is up");

    // The switch falls silent: BFD expires, the session ends.
    let expiry = ours.deadline().expect("a deadline while up");
    let change = ours.expired(expiry).expect("the check fails");
    say(&mut bench, checker.changed(change));
    assert!(!held(), "a failed check takes the route out");
    bench
        .core
        .link(&up1, LinkEvent::Down(crate::session::Ended::CheckFailed));
    checker.session_down();

    // The switch comes back without BFD: the same route, told again, is
    // carried once the new session has waited for BFD in vain.
    let back = expiry + Duration::from_secs(60);
    session_up(&mut bench);
    say(
        &mut bench,
        checker.session_up(ours.state() == State::Up, true, back),
    );
    bench.core.link(&up1, told());
    assert!(!held(), "not while the session waits for BFD");
    say(&mut bench, checker.waited(back + WAIT));
    assert!(held(), "the same route is carried again");

    // A switch that says its BFD is administratively down, and a host that
    // cannot run BFD: carried too.
    for (step, what) in [(0, "an admin down"), (1, "a host that cannot run BFD")] {
        bench
            .core
            .link(&up1, LinkEvent::Down(crate::session::Ended::Closed));
        checker.session_down();
        session_up(&mut bench);
        say(&mut bench, checker.session_up(false, true, back));
        bench.core.link(&up1, told());
        assert!(!held(), "{what}: not while the session waits for BFD");
        let passes = match step {
            0 => {
                let mut down = switch.packet();
                down.state = State::AdminDown;
                checker.heard(&ours, &down, back)
            }
            _ => checker.cannot_run(),
        };
        say(&mut bench, passes);
        assert!(held(), "{what}: carried");
    }
}

/// How long a link has carried, as the speaker says it to the worker, counts
/// from when it began to carry, not from its session's up: a session waiting
/// on its check has held nothing yet, and one whose check fails starts again.
#[test]
fn a_link_is_said_held_from_when_it_began_to_carry() {
    let mut bench = bench();
    let held = |bench: &Bench| {
        bench
            .core
            .seen()
            .links
            .iter()
            .find(|state| state.link.as_str() == "up1")
            .and_then(|state| state.held)
    };
    // As the link says a session up: its check, waiting for BFD, with it.
    session_up(&mut bench);
    bench.core.link(&Link::new("up1"), LinkEvent::Passes(false));
    assert_eq!(held(&bench), None, "not while its check has not passed");
    bench.core.link(&Link::new("up1"), LinkEvent::Passes(true));
    assert!(held(&bench).is_some(), "from when it carries");
    bench.core.link(&Link::new("up1"), LinkEvent::Passes(false));
    assert_eq!(held(&bench), None, "a failed check carries nothing");
}

/// Feeds what the left end's link task says into `core`, and gives `done`
/// each event of either end once `core` has taken it (true for the left
/// end's), until `done` says so or `within` passes.
async fn drive(
    core: &mut Speaker,
    left: &mut crate::link::space::Told,
    right: &mut crate::link::space::Told,
    within: Duration,
    mut done: impl FnMut(bool, &LinkEvent) -> bool,
) -> bool {
    tokio::time::timeout(within, async {
        loop {
            let (ours, event) = tokio::select! {
                Some((link, event)) = left.recv() => {
                    core.link(&link, event.clone());
                    (true, event)
                }
                Some((_, event)) = right.recv() => (false, event),
                else => return false,
            };
            if done(ours, &event) {
                return true;
            }
        }
    })
    .await
    .unwrap_or(false)
}

/// The issue's own sequence, at the link's level, with the link's own task
/// and BFD against a switch's: BFD comes up and the route the switch tells is
/// carried; the switch stops answering, BFD expires and the session ends; the
/// switch comes back without BFD and tells the same route, which is carried
/// once the new session has waited for BFD in vain. What the check of the
/// session before came to is not held against the new one.
#[test]
fn a_link_whose_check_failed_carries_the_route_a_switch_without_bfd_tells_after_the_wait() {
    use crate::check::WAIT;
    use crate::link::space::{cabled, elsewhere, namespaced_at, runtime, settings};
    use crate::wire::announce_endpoint;

    if !namespaced_at(
        "speaker::tests::a_link_whose_check_failed_carries_the_route_a_switch_without_bfd_tells_after_the_wait",
    ) {
        return;
    }
    let (right_events, mut right) = mpsc::unbounded_channel();
    let (to_first, first_in) = mpsc::unbounded_channel();
    let (to_second, second_in) = mpsc::unbounded_channel();
    let (stall, stalled) = tokio::sync::oneshot::channel::<()>();
    let (resume, resumed) = std::sync::mpsc::channel::<()>();
    let (tid, go) = elsewhere(move || {
        runtime().block_on(async move {
            let first = tokio::spawn(crate::link::run(
                Link::new("right"),
                settings(12, 9),
                true,
                first_in,
                right_events.clone(),
            ));
            let _ = stalled.await;
            // The switch answers nothing, its sockets left open, until the
            // test has seen the left end's check expire and its session end:
            // this thread's runtime is held, so nothing of the switch's runs.
            let _ = resumed.recv();
            first.abort();
            let _ = first.await;
            crate::link::run(
                Link::new("right"),
                settings(12, 9),
                false,
                second_in,
                right_events,
            )
            .await;
        });
    });
    cabled(tid);
    let _ = go.send(());
    let index = nix::net::if_::if_nametoindex("left").expect("the link's index");
    let left_link = Link::new("left");
    let table = Fake::default();
    let dir = tempfile::tempdir().expect("a directory");
    let (to_left, left_in) = mpsc::unbounded_channel();
    let reconciler = Reconciler::new(
        table.clone(),
        Fake::default(),
        Fake::<Ipv4Addr, ()>::default(),
    )
    .expect("read back");
    let config = Written {
        as_number: Some(Value::Number(65021)),
        endpoint: Some(Value::Text("10.255.0.11".to_owned())),
        links: vec!["left".to_owned()],
    }
    .read(Node {
        address: None,
        machines: virtax_fabric_endpoint::Block::parse("10.64.0.0/10").expect("a block"),
    })
    .expect("an endpoint");
    let mut core: Speaker = Core::new(
        &config,
        Own {
            as_number: AsNumber::new(NonZeroU32::new(65021).expect("not zero")),
            endpoint: EndpointAddress::new(Ipv4Addr::new(10, 255, 0, 11)).expect("an endpoint"),
            router: RouterAddress::new([2, 0, 10, 255, 0, 11]),
        },
        BTreeMap::from([(left_link.clone(), to_left)]),
        Record::load(dir.path().join("speaker.json")),
        reconciler,
        Gate::Open,
        &BTreeMap::from([(left_link, (index, true))]),
    );
    let switch = Own {
        as_number: AsNumber::new(NonZeroU32::new(65022).expect("not zero")),
        endpoint: EndpointAddress::new(Ipv4Addr::new(10, 255, 0, 1)).expect("an endpoint"),
        router: RouterAddress::new([2, 0, 10, 255, 0, 1]),
    };
    let far: Ipv4Net = "10.255.0.1/32".parse().expect("a block");
    let held = || table.held.borrow().contains_key(&far);
    runtime().block_on(async {
        let (left_events, mut left) = mpsc::unbounded_channel();
        let task = tokio::spawn(crate::link::run(
            Link::new("left"),
            settings(11, 9),
            true,
            left_in,
            left_events,
        ));
        // Each step waits for what it is about, however long a loaded host
        // takes, within a bound no healthy run comes near. The switch tells
        // its route on every session it has, as a switch does: a session
        // that loses the collision of both ends opening at once takes what
        // was told on it along.
        const STEP: Duration = Duration::from_secs(60);
        let tell = |to: &mpsc::UnboundedSender<Carried>, own: Ipv6Addr| {
            let _ = to.send(Carried::Send(vec![announce_endpoint(switch, own)], None));
        };
        let mut checked = false;
        assert!(
            drive(&mut core, &mut left, &mut right, STEP, |ours, event| {
                match (ours, event) {
                    (false, LinkEvent::Up { own, .. }) => tell(&to_first, *own),
                    (true, LinkEvent::Checked(crate::bfd::Change::Up)) => checked = true,
                    _ => {}
                }
                checked && held()
            })
            .await,
            "the route is carried once BFD is up"
        );

        let _ = stall.send(());
        let mut expired = false;
        let mut ended = None;
        assert!(
            drive(&mut core, &mut left, &mut right, STEP, |ours, event| {
                match (ours, event) {
                    (
                        true,
                        LinkEvent::Checked(crate::bfd::Change::Down(
                            crate::bfd::Why::DetectionTimeExpired,
                        )),
                    ) => expired = true,
                    (true, LinkEvent::Down(why)) => ended = Some((expired, why.clone())),
                    _ => {}
                }
                ended.is_some()
            })
            .await,
            "the session ends"
        );
        assert_eq!(
            ended,
            Some((true, crate::session::Ended::CheckFailed)),
            "BFD expired, and the session ended for it"
        );
        assert!(!held(), "a path BFD found dead carries nothing");
        let _ = resume.send(());

        // The switch comes back without BFD and tells the same route on each
        // of its sessions: it is carried only once the left end's latest
        // session has waited for BFD in vain.
        let mut left_up = None;
        let mut carried_after = None;
        assert!(
            drive(&mut core, &mut left, &mut right, STEP, |ours, event| {
                match (ours, event) {
                    (false, LinkEvent::Up { own, .. }) => tell(&to_second, *own),
                    (true, LinkEvent::Up { .. }) => left_up = Some(Instant::now()),
                    _ => {}
                }
                if held() {
                    carried_after = left_up.map(|up| up.elapsed());
                }
                held()
            })
            .await,
            "the same route is carried again"
        );
        let carried_after = carried_after.expect("carried on a session the left end said up");
        assert!(
            carried_after >= WAIT.mul_f32(0.9),
            "only once the session has waited for BFD: {carried_after:?}"
        );
        task.abort();
        let _ = task.await;
    });
}
