#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use std::time::Duration;

use fake::{Behaviour, Fake};
use virtax::{Arrival, Doing};
use virtax_client::api::cluster as c;
use virtax_cluster_proto as cluster;
use virtax_machine::proto as model;

const WHY: &str = "worker-1 did not take the machine within 0.05 s; it runs on here, and the move can be tried again";

/// Until the wait has read the machine since it asked for the move: what the test puts after it is a change the wait
/// is told of, never what its first read finds, however slowly the wait runs (under emulation a fixed sleep is not
/// enough). The fake answers a read in the same poll it records it.
async fn read_since_the_move(fake: &Fake) {
    fake.seen(|fake| {
        fake.methods()
            .iter()
            .skip_while(|method| *method != "Machine.Move")
            .any(|method| method == "Machine.Get")
    })
    .await;
}

#[tokio::test]
async fn a_move_called_off_at_its_bound_ends_the_wait_with_the_workers_words_even_when_only_a_change_tells_of_it()
 {
    let (fake, client) = Fake::start().await;
    let mut placed = fake::placed("mch_1", model::Phase::Running);
    placed.on = Some("worker-0".into());
    fake.state.put(placed);
    fake.behave(Behaviour {
        quiet: true,
        ..Behaviour::default()
    });
    let waiting = tokio::spawn({
        let client = client.clone();
        async move {
            client
                .machine("mch_1")
                .move_()
                .to("worker-1")
                .held_still_at_most(Duration::from_millis(50))
                .wait()
                .await
        }
    });
    read_since_the_move(&fake).await;
    let mut stayed = fake.state.machine("mch_1").unwrap();
    assert_eq!(stayed.moving.as_deref(), Some("worker-1"));
    stayed.moving = None;
    stayed.called_off = Some(cluster::LastCalledOff {
        doing: cluster::Doing::Move.into(),
        why: WHY.into(),
        at: None,
    });
    fake.state.put(stayed);
    fake.state.emit(c::event::What::Changed(c::Changed {
        of: c::changed::Of::Machine.into(),
        id: "mch_1".into(),
        gone: false,
    }));
    let arrival = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the wait ends")
        .unwrap()
        .unwrap();
    match arrival {
        Arrival::CalledOff {
            machine,
            doing: Doing::Move,
            why,
        } => {
            assert_eq!(why, WHY);
            assert_eq!(machine.on.map(String::from).as_deref(), Some("worker-0"));
        }
        other => panic!("the move ended as {other:?}"),
    }
}

/// A move put on its destination at the switch has not got there while that worker holds it as arriving: brought
/// back, the wait ends in the call-off; left there, once it no longer arrives.
#[tokio::test]
async fn a_move_arriving_after_the_switch_ends_in_its_call_off_when_brought_back_and_lands_once_it_settles()
 {
    for brought_back in [true, false] {
        let (fake, client) = Fake::start().await;
        let mut placed = fake::placed("mch_1", model::Phase::Running);
        placed.on = Some("worker-0".into());
        fake.state.put(placed);
        fake.behave(Behaviour {
            quiet: true,
            ..Behaviour::default()
        });
        let waiting = tokio::spawn({
            let client = client.clone();
            async move { client.machine("mch_1").move_().to("worker-1").wait().await }
        });
        read_since_the_move(&fake).await;
        let mut switched = fake.state.machine("mch_1").unwrap();
        switched.on = Some("worker-1".into());
        switched.moving = None;
        switched.arriving = Some(cluster::Arriving {
            from: "worker-0".into(),
        });
        fake.state.put(switched.clone());
        fake.state
            .emit(c::event::What::MachineMoved(c::MachineMoved {
                machine: "mch_1".into(),
                from: "worker-0".into(),
                to: "worker-1".into(),
            }));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !waiting.is_finished(),
            "a machine still arriving has not got there"
        );
        let mut after = switched;
        after.arriving = None;
        if brought_back {
            after.on = Some("worker-0".into());
            after.called_off = Some(cluster::LastCalledOff {
                doing: cluster::Doing::Move.into(),
                why: WHY.into(),
                at: None,
            });
        }
        fake.state.put(after);
        fake.state.emit(c::event::What::Changed(c::Changed {
            of: c::changed::Of::Machine.into(),
            id: "mch_1".into(),
            gone: false,
        }));
        let arrival = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("the wait ends")
            .unwrap()
            .unwrap();
        match (brought_back, arrival) {
            (
                true,
                Arrival::CalledOff {
                    machine,
                    doing: Doing::Move,
                    why,
                },
            ) => {
                assert_eq!(why, WHY);
                assert_eq!(machine.on.map(String::from).as_deref(), Some("worker-0"));
            }
            (false, Arrival::Arrived(machine)) => {
                assert_eq!(machine.on.map(String::from).as_deref(), Some("worker-1"));
            }
            (_, other) => panic!("brought back {brought_back}: the move ended as {other:?}"),
        }
    }
}

/// The record a bring-back leaves on a cluster below rules 9 (the machine back on the worker it left, no move under way,
/// no arrival, no call-off) is also the record from before the move, which a read from a node behind the move's
/// agreement shows: it reads again until the switch was seen, here by the event that the machine moved to the worker
/// it went to, and only then ends as undone, in the wait's own words.
#[tokio::test]
async fn a_move_back_on_its_source_is_undone_only_once_the_switch_was_seen() {
    let (fake, client) = Fake::start().await;
    let mut placed = fake::placed("mch_1", model::Phase::Running);
    placed.on = Some("worker-0".into());
    fake.state.put(placed);
    fake.behave(Behaviour {
        quiet: true,
        ..Behaviour::default()
    });
    let waiting = tokio::spawn({
        let client = client.clone();
        async move { client.machine("mch_1").move_().to("worker-1").wait().await }
    });
    read_since_the_move(&fake).await;
    let mut stale = fake.state.machine("mch_1").unwrap();
    stale.on = Some("worker-0".into());
    stale.moving = None;
    stale.arriving = None;
    stale.called_off = None;
    fake.state.put(stale);
    fake.state.emit(c::event::What::Changed(c::Changed {
        of: c::changed::Of::Machine.into(),
        id: "mch_1".into(),
        gone: false,
    }));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !waiting.is_finished(),
        "the record from before the move ends nothing"
    );
    fake.state
        .emit(c::event::What::MachineMoved(c::MachineMoved {
            machine: "mch_1".into(),
            from: "worker-0".into(),
            to: "worker-1".into(),
        }));
    let arrival = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the wait ends")
        .unwrap()
        .unwrap();
    assert!(
        matches!(&arrival, Arrival::CalledOff { doing: Doing::Move, why, .. }
            if why == "the move was undone: the machine is on worker-0 again"),
        "{arrival:?}"
    );
}

/// The switch seen by a read, the machine arriving where it went, makes the record back on its source undone.
#[tokio::test]
async fn a_move_seen_arriving_then_back_on_its_source_is_undone() {
    let arrival = after_the_move(vec![
        on("worker-1", |placed| {
            placed.arriving = Some(cluster::Arriving {
                from: "worker-0".into(),
            });
        }),
        on("worker-0", |_| {}),
    ])
    .await;
    assert!(
        matches!(&arrival, Arrival::CalledOff { doing: Doing::Move, why, .. }
            if why == "the move was undone: the machine is on worker-0 again"),
        "{arrival:?}"
    );
}

/// A machine taken on from the worker it was moving to before a read saw it there, by a drain or a second move, has
/// got there: it is arriving elsewhere from that worker, which it can only be once it had landed there.
#[tokio::test]
async fn a_move_taken_on_from_where_it_went_before_it_was_read_there_has_arrived() {
    let (fake, client) = Fake::start().await;
    let mut placed = fake::placed("mch_1", model::Phase::Running);
    placed.on = Some("worker-0".into());
    fake.state.put(placed);
    fake.behave(Behaviour {
        quiet: true,
        ..Behaviour::default()
    });
    let waiting = tokio::spawn({
        let client = client.clone();
        async move { client.machine("mch_1").move_().to("worker-1").wait().await }
    });
    read_since_the_move(&fake).await;
    let mut on = fake.state.machine("mch_1").unwrap();
    on.on = Some("worker-2".into());
    on.moving = None;
    on.arriving = Some(cluster::Arriving {
        from: "worker-1".into(),
    });
    fake.state.put(on);
    fake.state.emit(c::event::What::Changed(c::Changed {
        of: c::changed::Of::Machine.into(),
        id: "mch_1".into(),
        gone: false,
    }));
    let arrival = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the wait ends")
        .unwrap()
        .unwrap();
    assert!(matches!(arrival, Arrival::Arrived(_)), "{arrival:?}");
}

/// What a read shows after the move was asked: the wait's answer for each record of the machine on the worker it went
/// to, which ends one move's wait whatever is asked of the machine afterwards.
async fn after_the_move(records: Vec<cluster::Placed>) -> Arrival {
    let (fake, client) = Fake::start().await;
    let mut placed = fake::placed("mch_1", model::Phase::Running);
    placed.on = Some("worker-0".into());
    fake.state.put(placed);
    fake.behave(Behaviour {
        quiet: true,
        ..Behaviour::default()
    });
    let waiting = tokio::spawn({
        let client = client.clone();
        async move { client.machine("mch_1").move_().to("worker-1").wait().await }
    });
    read_since_the_move(&fake).await;
    let last = records.len() - 1;
    for (at, record) in records.into_iter().enumerate() {
        let reads = gets(&fake);
        fake.state.put(record);
        fake.state.emit(c::event::What::Changed(c::Changed {
            of: c::changed::Of::Machine.into(),
            id: "mch_1".into(),
            gone: false,
        }));
        if at < last {
            // Each record is read before the next is put: the wait is to judge every one, however slowly it runs.
            fake.seen(|fake| gets(fake) > reads).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(
                !waiting.is_finished(),
                "record {at} is not where the wait ends"
            );
        }
    }
    tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the wait ends")
        .unwrap()
        .unwrap()
}

/// How many times the machine has been read so far.
fn gets(fake: &Fake) -> usize {
    fake.methods()
        .iter()
        .filter(|method| *method == "Machine.Get")
        .count()
}

fn on(worker: &str, change: impl FnOnce(&mut cluster::Placed)) -> cluster::Placed {
    let mut placed = fake::placed("mch_1", model::Phase::Running);
    placed.on = Some(worker.into());
    change(&mut placed);
    placed
}

fn move_called_off() -> Option<cluster::LastCalledOff> {
    Some(cluster::LastCalledOff {
        doing: cluster::Doing::Move.into(),
        why: WHY.into(),
        at: None,
    })
}

#[tokio::test]
async fn a_move_on_the_worker_it_went_to_has_landed_though_a_second_move_is_under_way() {
    let arrival = after_the_move(vec![on("worker-1", |placed| {
        placed.moving = Some("worker-2".into());
    })])
    .await;
    assert!(matches!(arrival, Arrival::Arrived(_)), "{arrival:?}");
}

#[tokio::test]
async fn a_move_on_the_worker_it_went_to_has_landed_though_a_call_off_is_recorded() {
    let arrival = after_the_move(vec![on("worker-1", |placed| {
        placed.called_off = move_called_off();
    })])
    .await;
    assert!(matches!(arrival, Arrival::Arrived(_)), "{arrival:?}");
}

#[tokio::test]
async fn a_move_still_arriving_with_a_call_off_recorded_reads_again_and_ends_in_it_once_brought_back()
 {
    let arrival = after_the_move(vec![
        on("worker-1", |placed| {
            placed.arriving = Some(cluster::Arriving {
                from: "worker-0".into(),
            });
            placed.called_off = move_called_off();
        }),
        on("worker-0", |placed| placed.called_off = move_called_off()),
    ])
    .await;
    assert!(
        matches!(&arrival, Arrival::CalledOff { doing: Doing::Move, why, .. } if why == WHY),
        "{arrival:?}"
    );
}

/// A machine on a third worker with nothing under way, nothing arriving and no call-off was moved on from where it
/// went, or placed again, before a read saw it land: the wait ends as overtaken, never reading on.
#[tokio::test]
async fn a_move_found_on_a_third_worker_with_nothing_under_way_ends_as_overtaken() {
    let arrival = after_the_move(vec![on("worker-2", |_| {})]).await;
    assert!(
        matches!(&arrival, Arrival::Overtaken(machine) if machine.on.as_ref().map(|on| on.as_str()) == Some("worker-2")),
        "{arrival:?}"
    );
}

/// A move asked of a cluster whose node answers reads from behind the move's agreement: the machine's record is left as
/// it was before the move, here on worker-0 with `before` changed into it.
async fn behind(
    before: impl FnOnce(&mut cluster::Placed),
) -> (
    Fake,
    tokio::task::JoinHandle<Result<Arrival, virtax::Error>>,
) {
    let (fake, client) = Fake::start().await;
    let mut placed = fake::placed("mch_1", model::Phase::Running);
    placed.on = Some("worker-0".into());
    before(&mut placed);
    fake.state.put(placed);
    fake.behave(Behaviour {
        behind: true,
        ..Behaviour::default()
    });
    let waiting =
        tokio::spawn(async move { client.machine("mch_1").move_().to("worker-1").wait().await });
    read_since_the_move(&fake).await;
    (fake, waiting)
}

fn changed() -> c::event::What {
    c::event::What::Changed(c::Changed {
        of: c::changed::Of::Machine.into(),
        id: "mch_1".into(),
        gone: false,
    })
}

async fn ended(waiting: tokio::task::JoinHandle<Result<Arrival, virtax::Error>>) -> Arrival {
    tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the wait ends")
        .unwrap()
        .unwrap()
}

/// A record far behind, arriving on `from` from an earlier move, is no switch of this one: the record on `from` with
/// nothing under way that follows it reads again, until this move's switch is seen.
#[tokio::test]
async fn a_record_arriving_from_an_earlier_move_is_no_switch_of_this_one() {
    let (fake, waiting) = behind(|placed| {
        placed.arriving = Some(cluster::Arriving {
            from: "worker-9".into(),
        });
    })
    .await;
    let mut settled = fake.state.machine("mch_1").unwrap();
    settled.arriving = None;
    fake.state.put(settled);
    fake.state.emit(changed());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !waiting.is_finished(),
        "an earlier move's arrival is no switch of this one"
    );
    fake.state
        .emit(c::event::What::MachineMoved(c::MachineMoved {
            machine: "mch_1".into(),
            from: "worker-0".into(),
            to: "worker-1".into(),
        }));
    let arrival = ended(waiting).await;
    assert!(
        matches!(&arrival, Arrival::CalledOff { why, .. } if why == "the move was undone: the machine is on worker-0 again"),
        "{arrival:?}"
    );
}

/// A read from behind the move's agreement still shows the call-off of the move before it: it is not this move's,
/// and reads again, until this move's own call-off is told.
#[tokio::test]
async fn the_call_off_of_the_move_before_ends_nothing_until_this_moves_is_told() {
    let (fake, waiting) = behind(|placed| {
        placed.called_off = Some(cluster::LastCalledOff {
            doing: cluster::Doing::Move.into(),
            why: "the move before".into(),
            at: None,
        });
    })
    .await;
    assert!(
        !waiting.is_finished(),
        "the move before's call-off is not this move's"
    );
    let mut now = fake.state.machine("mch_1").unwrap();
    now.called_off = Some(cluster::LastCalledOff {
        doing: cluster::Doing::Move.into(),
        why: WHY.into(),
        at: None,
    });
    fake.state.put(now);
    fake.state
        .emit(c::event::What::MachineCalledOff(c::MachineCalledOff {
            machine: "mch_1".into(),
            doing: c::machine_called_off::Doing::Move.into(),
            why: WHY.into(),
        }));
    let arrival = ended(waiting).await;
    assert!(
        matches!(&arrival, Arrival::CalledOff { why, .. } if why == WHY),
        "{arrival:?}"
    );
}

/// A wait asks for the move only once its stream of events has started: here the stream starts late, and the move is
/// called off before the wait can read the machine, so the read shows a call-off it cannot tell from the one before
/// it. Only the call-off's event, told on the stream, ends the wait; asked before the stream started, it was told to
/// no one and the wait went on for ever.
#[tokio::test]
async fn a_move_called_off_before_its_first_read_ends_the_wait_though_its_stream_started_late() {
    let (fake, client) = Fake::start().await;
    let mut placed = fake::placed("mch_1", model::Phase::Running);
    placed.on = Some("worker-0".into());
    fake.state.put(placed);
    fake.behave(Behaviour {
        call_off: Some(WHY.into()),
        at_once: true,
        events_late: Some(Duration::from_millis(600)),
        ..Behaviour::default()
    });
    let arrival = tokio::time::timeout(
        Duration::from_secs(5),
        client.machine("mch_1").move_().to("worker-1").wait(),
    )
    .await
    .expect("the wait ends")
    .unwrap();
    assert!(
        matches!(&arrival, Arrival::CalledOff { doing: Doing::Move, why, .. } if why == WHY),
        "{arrival:?}"
    );
    let order = fake.methods();
    let events = order.iter().position(|method| method == "Cluster.Events");
    let moved = order.iter().position(|method| method == "Machine.Move");
    assert!(events < moved, "{order:?}");
}

/// Several events can share one position, the events of one change. A wait whose events break between two of them
/// follows them again from the position before, so the second still comes: here the call-off's event, the only thing
/// that tells a call-off the node behind the move still shows is this move's.
#[tokio::test]
async fn a_call_off_told_after_another_event_of_its_change_ends_the_wait_though_the_events_broke_between_them()
 {
    let (fake, client) = Fake::start().await;
    let mut placed = fake::placed("mch_1", model::Phase::Running);
    placed.on = Some("worker-0".into());
    placed.called_off = Some(cluster::LastCalledOff {
        doing: cluster::Doing::Move.into(),
        why: WHY.into(),
        at: None,
    });
    fake.state.put(placed);
    fake.behave(Behaviour {
        behind: true,
        ..Behaviour::default()
    });
    let waiting = tokio::spawn({
        let client = client.clone();
        async move { client.machine("mch_1").move_().to("worker-1").wait().await }
    });
    read_since_the_move(&fake).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !waiting.is_finished(),
        "a call-off read on a node behind the move may be the one before it"
    );
    *fake::lock(&fake.state.cut) = Some((fake.state.next_at(), 1));
    fake.state.emit_together(vec![
        c::event::What::DiskReady(c::DiskReady {
            disk: "dsk_1".into(),
        }),
        c::event::What::MachineCalledOff(c::MachineCalledOff {
            machine: "mch_1".into(),
            doing: c::machine_called_off::Doing::Move.into(),
            why: WHY.into(),
        }),
    ]);
    let arrival = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the wait ends: the call-off's event came though the events broke before it")
        .unwrap()
        .unwrap();
    assert!(
        matches!(arrival, Arrival::CalledOff { doing: Doing::Move, ref why, .. } if why == WHY),
        "{arrival:?}"
    );
}
