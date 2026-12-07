use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use tonic::transport::Server;
use virtax_cluster::proto::{self, Placed, change, reported};
use virtax_cluster::{Common, Node, ports};
use virtax_machine::proto as model;

use super::*;

fn agreed(at: u64, machines: Vec<MachineEvent>) -> Agreed {
    Agreed {
        change: proto::Change::default(),
        at: Position(at),
        trace: None,
        machines,
    }
}

fn phase(machine: &str, from: i32, to: i32) -> MachineEvent {
    MachineEvent::Phase {
        machine: machine.to_owned(),
        from,
        to,
    }
}

fn to(at: u64, told: u64, since: u64, state: proto::State) -> Following {
    Following {
        at: Position(at),
        state: Arc::new(state),
        told: Position(told),
        since: Position(since),
    }
}

/// Each change of a stretch is taken with what it did to machines, at its
/// own position, up to the last change sent with the state; a change of the
/// next state is kept for it.
#[tokio::test]
async fn a_stretch_is_told_change_by_change_and_a_later_change_waits_for_its_state() {
    let (send, mut changes) = broadcast::channel(16);
    for (at, from, to) in [(3, 0, 1), (4, 1, 0), (5, 0, 1), (7, 1, 2)] {
        send.send(agreed(at, vec![phase("m", from, to)]))
            .expect("sent");
    }
    let mut ahead = None;
    let told = told_apart(
        &mut changes,
        &mut ahead,
        Position(2),
        &to(6, 5, 0, proto::State::default()),
    )
    .await
    .expect("each change was followed");
    assert_eq!(
        told,
        vec![
            (Position(3), phase("m", 0, 1)),
            (Position(4), phase("m", 1, 0)),
            (Position(5), phase("m", 0, 1)),
        ],
        "stopped and started again at once gives both changes of phase"
    );
    assert!(
        ahead.is_none(),
        "it stops at the last change sent with the state"
    );
    let told = told_apart(
        &mut changes,
        &mut ahead,
        Position(6),
        &to(9, 7, 0, proto::State::default()),
    )
    .await
    .expect("followed");
    assert_eq!(told, vec![(Position(7), phase("m", 1, 2))]);
    send.send(agreed(12, vec![phase("m", 2, 1)])).expect("sent");
    let told = told_apart(
        &mut changes,
        &mut ahead,
        Position(9),
        &to(10, 12, 0, proto::State::default()),
    )
    .await
    .expect("followed");
    assert!(told.is_empty(), "a change after the state is not its own");
    assert_eq!(
        ahead.as_ref().map(|agreed| agreed.at),
        Some(Position(12)),
        "it is kept for its state"
    );
}

/// A node that fell behind the agreed changes, or that was handed the state
/// whole within the stretch, cannot tell it change by change.
#[tokio::test]
async fn a_stretch_not_followed_change_by_change_is_said_so() {
    let (send, mut changes) = broadcast::channel(2);
    for at in 1..=5 {
        send.send(agreed(at, vec![phase("m", 0, 1)])).expect("sent");
    }
    let mut ahead = None;
    assert_eq!(
        told_apart(
            &mut changes,
            &mut ahead,
            Position(0),
            &to(5, 5, 0, proto::State::default())
        )
        .await,
        None,
        "it fell behind"
    );
    let (_send, mut changes) = broadcast::channel::<Agreed>(2);
    assert_eq!(
        told_apart(
            &mut changes,
            &mut ahead,
            Position(5),
            &to(9, 5, 8, proto::State::default())
        )
        .await,
        None,
        "it was handed the state whole at 8"
    );
}

fn machine(id: &str, phase: model::Phase, on: Option<&str>) -> Placed {
    Placed {
        id: id.to_owned(),
        phase: phase as i32,
        on: on.map(str::to_owned),
        ..Default::default()
    }
}

/// When a stretch could not be followed change by change, what happened to
/// machines in it is told together at its last position, from the
/// comparison; when it could, the comparison tells no machine event and
/// each change's own come first, each at its position.
#[test]
fn a_stretch_not_followed_tells_machines_together_and_one_followed_tells_them_apart() {
    let before = proto::State {
        machines: vec![machine("m1", model::Phase::Running, Some("w1"))],
        ..Default::default()
    };
    let after = proto::State {
        machines: vec![
            machine("m1", model::Phase::Running, Some("w2")),
            machine("m2", model::Phase::Stopped, None),
        ],
        networks: vec![model::Network {
            id: String::from("n1"),
            ..Default::default()
        }],
        ..Default::default()
    };
    let merged = stretch(Position(3), &before, &to(9, 8, 0, after.clone()), None);
    let whats: Vec<(u64, &What)> = merged
        .iter()
        .map(|event| (event.at, event.what.as_ref().expect("a what")))
        .collect();
    assert!(
        whats.iter().all(|(at, _)| *at == 9),
        "together, at the stretch's last position: {whats:?}"
    );
    assert!(
        whats
            .iter()
            .any(|(_, what)| matches!(what, What::MachineCreated(_)))
    );
    assert!(
        whats
            .iter()
            .any(|(_, what)| matches!(what, What::MachineMoved(_)))
    );
    assert!(
        whats
            .iter()
            .any(|(_, what)| matches!(what, What::NetworkCreated(_)))
    );
    let apart = stretch(
        Position(3),
        &before,
        &to(9, 8, 0, after),
        Some(vec![(
            Position(5),
            MachineEvent::Created {
                machine: String::from("m2"),
            },
        )]),
    );
    let whats: Vec<(u64, &What)> = apart
        .iter()
        .map(|event| (event.at, event.what.as_ref().expect("a what")))
        .collect();
    assert_eq!(whats.len(), 3, "{whats:?}");
    assert!(
        matches!(whats[0], (5, What::MachineCreated(_))),
        "{whats:?}"
    );
    assert!(
        whats[1..]
            .iter()
            .all(|(at, what)| *at == 9 && !told_by_change(what)),
        "the comparison tells no machine event: {whats:?}"
    );
}

fn common(address: std::net::Ipv4Addr) -> Common {
    toml::from_str(&format!(
        "controls = [{{ name = \"ctl-0\", at = \"{address}\" }}]\nkek = \"kek\"\nnode_key = \"node\""
    ))
    .expect("the configuration reads")
}

fn change(change: change::Change) -> proto::Change {
    proto::Change {
        change: Some(change),
    }
}

fn report(what: reported::Reported) -> proto::Change {
    change(change::Change::Reported(proto::Reported {
        reported: Some(what),
        ..Default::default()
    }))
}

fn transition(machine: &str, to: model::Phase) -> proto::Change {
    report(reported::Reported::Transition(proto::Transition {
        machine: machine.to_owned(),
        to: to as i32,
        on: String::from("w1"),
    }))
}

/// One machine's life: its disk, made, run, stopped and started again at
/// once, stopped, and removed with its disk; some of it refused, as in a
/// cluster.
fn life(n: usize) -> Vec<proto::Change> {
    let disk = format!("dsk_{n:04}");
    let id = format!("mch_{n:04}");
    vec![
        change(change::Change::CreateDisk(proto::CreateDisk {
            id: disk.clone(),
            made: None,
            size: 1 << 30,
            described: None,
            live: format!("{disk}-live"),
            base: format!("{disk}-base"),
        })),
        report(reported::Reported::Ready(proto::ReadyDisk {
            disk: disk.clone(),
            size: 0,
            says: None,
        })),
        change(change::Change::CreateMachine(proto::CreateMachine {
            id: id.clone(),
            made: None,
            start: Some(model::Start {
                from: Some(model::start::From::Efi(model::FromEfi {
                    disk: disk.clone(),
                    size: Some(model::Size {
                        cpus: 1,
                        memory: 1 << 20,
                        most: None,
                    }),
                })),
            }),
            described: None,
            devices: Vec::new(),
            on: String::from("w1"),
        })),
        transition(&id, model::Phase::Running),
        transition(&id, model::Phase::Stopped),
        transition(&id, model::Phase::Running),
        change(change::Change::CreateNetwork(proto::CreateNetwork {
            id: format!("net_{n:04}"),
            made: None,
            described: None,
            range: None,
        })),
        transition(&id, model::Phase::Stopped),
        change(change::Change::RemoveMachine(proto::RemoveMachine {
            machine: id.clone(),
        })),
        change(change::Change::RemoveDisk(proto::RemoveDisk { disk })),
    ]
}

/// A long run of changes made by several callers at once, so that this node
/// moves on by stretches of several changes, is recorded in the order of
/// position with both sources in it: every machine event of every change at
/// that change's place, as the node's agreed changes said it, and a reader
/// cut off after any event that asks again from just before that event's
/// place, dropping what it already has of that place, misses nothing and is
/// told only that place's events twice.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_run_is_recorded_in_order_and_a_reader_cut_off_anywhere_misses_nothing() {
    let keep = tempfile::tempdir().expect("a directory");
    let address = virtax_program::testing::loopback();
    let common = common(address);
    let cluster = Arc::new(
        Cluster::start(
            Node::Control(common.controls[0].clone()),
            common.clone(),
            keep.path(),
        )
        .await
        .expect("the node starts"),
    );
    let stop = CancellationToken::new();
    tokio::spawn(virtax_program::serve_tcp(
        Server::builder().add_service(cluster.replica()),
        SocketAddr::new(IpAddr::V4(address), ports::REPLICA),
        stop.clone(),
    ));
    tokio::time::timeout(Duration::from_secs(30), async {
        while !cluster.is_leader() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("it leads");
    for setup in [
        change(change::Change::Join(proto::JoinNode {
            name: String::from("w1"),
            at: String::from("10.0.0.1"),
            kind: proto::NodeKind::Worker as i32,
            applies: None,
        })),
        change(change::Change::Capacity(proto::Capacity {
            node: String::from("w1"),
            cpus: 1_000_000,
            memory_total: 1 << 50,
            ..Default::default()
        })),
    ] {
        cluster.proposer().propose(setup).await.expect("agreed");
    }
    let mut heard = cluster.repository().subscribe().expect("agreed changes");
    let log = Arc::new(Log::default());
    tokio::spawn(Arc::clone(&log).record(Arc::clone(cluster.repository()), stop.clone()));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut making = tokio::task::JoinSet::new();
    for caller in 0..8 {
        let cluster = Arc::clone(&cluster);
        making.spawn(async move {
            for n in 0..12 {
                for one in life(caller * 100 + n) {
                    let _ = cluster.proposer().propose(one).await;
                }
            }
        });
    }
    making.join_all().await;
    let last = cluster.repository().agreed().0;
    tokio::time::timeout(Duration::from_secs(30), async {
        while log.upto() < last.0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the log records up to the last change");
    let mut said: Vec<(u64, What)> = Vec::new();
    while let Ok(agreed) = heard.try_recv() {
        said.extend(
            agreed
                .machines
                .into_iter()
                .map(|event| (agreed.at.0, what_of(event))),
        );
    }
    let (events, _) = log.since(log.first(Some(0)));
    assert!(
        events.windows(2).all(|two| two[0].at <= two[1].at),
        "in the order of position"
    );
    let told: Vec<(u64, What)> = events
        .iter()
        .filter_map(|event| {
            let what = event.what.clone()?;
            told_by_change(&what).then_some((event.at, what))
        })
        .collect();
    assert_eq!(
        told, said,
        "every machine event of every change, at its place, once"
    );
    let twice = told
        .iter()
        .filter(|(_, what)| matches!(what, What::MachinePhase(phase) if phase.to == model::Phase::Running as i32))
        .count();
    assert!(twice >= 8 * 12 * 2, "each life was started twice: {twice}");
    let stretches = events
        .windows(2)
        .filter(|two| {
            two[0].at < two[1].at
                && two[1]
                    .what
                    .as_ref()
                    .is_some_and(|what| !told_by_change(what))
                && two[0].what.as_ref().is_some_and(told_by_change)
        })
        .count();
    assert!(stretches > 0, "some stretches mixed both sources");
    for cut in 0..events.len() {
        let place = events[cut].at;
        let (again, _) = log.since(log.first(Some(place - 1)));
        let had = events[..=cut]
            .iter()
            .filter(|event| event.at == place)
            .count();
        assert!(
            again[..had].iter().all(|event| event.at == place),
            "cut after {cut}: what is told twice is of the place cut through"
        );
        let mut read: Vec<Event> = events[..=cut].to_vec();
        read.extend(again.into_iter().skip(had));
        assert_eq!(
            read, events,
            "cut after {cut}: nothing missed, nothing more"
        );
    }
    stop.cancel();
}
