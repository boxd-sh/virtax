#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use std::time::Duration;

use fake::{Behaviour, Fake};
use virtax::{Arrival, Doing};
use virtax_client::api::cluster as c;
use virtax_cluster_proto as cluster;
use virtax_machine::proto as model;

const WHY: &str = "worker-1 did not take the machine within 0.05 s; it runs on here, and the move can be tried again";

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
    while !fake.methods().iter().any(|method| method == "Machine.Move") {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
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
        while !fake.methods().iter().any(|method| method == "Machine.Move") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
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
