#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use std::future::IntoFuture;
use std::time::Duration;

use fake::{Behaviour, Fake, placed};
use tokio_stream::StreamExt;
use virtax::{Arrival, Bytes, Doing, Phase, Size, UsesService};
use virtax_client::api::{cluster as c, inside as i, machine as m};
use virtax_machine::proto as model;

const WITHIN: Duration = Duration::from_secs(5);

fn sends<T: Send + 'static>(_: &T) {}

#[tokio::test]
async fn a_start_that_is_waited_on_ends_when_the_machine_runs() {
    let (fake, client) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Stopped));
    let arrival = tokio::time::timeout(WITHIN, client.machine("mch_1").start().wait())
        .await
        .unwrap()
        .unwrap();
    let Arrival::Arrived(machine) = arrival else {
        panic!("{arrival:?}")
    };
    assert_eq!(machine.phase, Phase::Running);
    assert_eq!(machine.on.map(String::from).as_deref(), Some("worker-1"));
    let methods = fake.methods();
    assert_eq!(
        methods[..2],
        ["Cluster.Events", "Machine.Start"],
        "the events are followed from before the call"
    );
    let [events] = fake
        .asked::<c::EventsRequest>("Cluster.Events")
        .try_into()
        .unwrap();
    assert_eq!(
        (events.machine.as_deref(), events.follow),
        (Some("mch_1"), Some(true))
    );
}

#[tokio::test]
async fn a_hibernation_that_is_called_off_ends_the_wait_with_the_clusters_words() {
    let (fake, client) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Running));
    fake.behave(Behaviour {
        call_off: Some("the pool has no room for its memory".into()),
        ..Behaviour::default()
    });
    let arrival = tokio::time::timeout(WITHIN, client.machine("mch_1").hibernate().wait())
        .await
        .unwrap()
        .unwrap();
    let Arrival::CalledOff {
        machine,
        doing,
        why,
    } = arrival
    else {
        panic!("{arrival:?}")
    };
    assert_eq!(doing, Doing::Hibernation);
    assert_eq!(why, "the pool has no room for its memory");
    assert_eq!(machine.phase, Phase::Running);
}

#[tokio::test]
async fn a_wait_ends_when_someone_asks_for_something_else_meanwhile() {
    let (fake, client) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Stopped));
    fake.behave(Behaviour {
        stuck: true,
        ..Behaviour::default()
    });
    let waiting = tokio::spawn(client.machine("mch_1").start().wait());
    fake.seen(|fake| {
        fake.state
            .machine("mch_1")
            .is_some_and(|machine| machine.wanted() == model::Phase::Running)
    })
    .await;
    client.machine("mch_1").stop().await.unwrap();
    let arrival = tokio::time::timeout(WITHIN, waiting)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Arrival::Overtaken(machine) = arrival else {
        panic!("{arrival:?}")
    };
    assert_eq!(machine.wanted, Phase::Stopped);
}

#[tokio::test]
async fn giving_up_a_wait_gives_up_only_the_wait() {
    let (fake, client) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Stopped));
    fake.behave(Behaviour {
        stuck: true,
        ..Behaviour::default()
    });
    let waiting = client.machine("mch_1").start().wait();
    let started = fake.seen(|fake| {
        fake.methods()
            .iter()
            .any(|method| method == "Machine.Start")
    });
    tokio::select! {
        arrival = waiting => panic!("a stuck machine never arrives: {arrival:?}"),
        () = started => {}
    }
    assert_eq!(
        client.machines().get("mch_1").await.unwrap().wanted,
        Phase::Running
    );
}

#[tokio::test]
async fn a_machine_that_is_made_and_waited_on_ends_when_it_runs() {
    let (fake, client) = Fake::start().await;
    let made = client
        .machines()
        .create_oci("dsk_boot", Size::new(1, Bytes::gib(1)))
        .name("web")
        .wait();
    sends(&made);
    let arrival = tokio::time::timeout(WITHIN, made).await.unwrap().unwrap();
    let Arrival::Arrived(machine) = arrival else {
        panic!("{arrival:?}")
    };
    assert_eq!(machine.phase, Phase::Running);
    assert_eq!(fake.methods()[..2], ["Cluster.Events", "Machine.Create"]);
    let [events] = fake
        .asked::<c::EventsRequest>("Cluster.Events")
        .try_into()
        .unwrap();
    assert_eq!(
        events.machine, None,
        "a machine being made has no id to follow yet"
    );
}

#[tokio::test]
async fn a_move_that_is_waited_on_ends_where_it_went_or_says_why_it_did_not() {
    let (fake, client) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Running));
    let arrival = tokio::time::timeout(
        WITHIN,
        client.machine("mch_1").move_().to("worker-3").wait(),
    )
    .await
    .unwrap()
    .unwrap();
    let Arrival::Arrived(machine) = arrival else {
        panic!("{arrival:?}")
    };
    assert_eq!(machine.on.map(String::from).as_deref(), Some("worker-3"));
    assert_eq!(machine.moving, None);

    fake.behave(Behaviour {
        call_off: Some("the switch took too long".into()),
        ..Behaviour::default()
    });
    let arrival = tokio::time::timeout(WITHIN, client.machine("mch_1").move_().wait())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(
            arrival,
            Arrival::CalledOff {
                doing: Doing::Move,
                ..
            }
        ),
        "{arrival:?}"
    );
}

#[tokio::test]
async fn an_earlier_call_off_does_not_end_a_stop() {
    let (fake, client) = Fake::start().await;
    let mut machine = placed("mch_1", model::Phase::Running);
    machine.called_off = Some(virtax_cluster_proto::LastCalledOff {
        doing: virtax_cluster_proto::Doing::Hibernation.into(),
        why: "long ago".into(),
        at: None,
    });
    fake.state.put(machine);
    let stopping = client.machine("mch_1").stop().force().wait();
    let arrival = tokio::time::timeout(WITHIN, stopping)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(&arrival, Arrival::Arrived(machine) if machine.phase == Phase::Stopped),
        "{arrival:?}"
    );
}

#[tokio::test]
async fn a_watch_gives_the_machine_as_it_changes_until_it_is_removed() {
    let (fake, client) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Running));
    let mut watch = client.machine("mch_1").watch();
    sends(&watch);
    let first = tokio::time::timeout(WITHIN, watch.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(first.phase, Phase::Running);
    client.machine("mch_1").stop().await.unwrap();
    let mut phases = Vec::new();
    while let Some(machine) = tokio::time::timeout(WITHIN, StreamExt::next(&mut watch))
        .await
        .unwrap()
    {
        let machine = machine.unwrap();
        phases.push(machine.phase);
        if machine.phase == Phase::Stopped
            && phases
                .iter()
                .filter(|phase| **phase == Phase::Stopped)
                .count()
                == 1
        {
            client.machine("mch_1").remove().await.unwrap();
        }
    }
    assert_eq!(phases.last(), Some(&Phase::Stopped));
}

#[tokio::test]
async fn adding_by_how_much_reads_the_machine_and_asks_for_the_total() {
    let (fake, client) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Running));
    let web = client.machine("mch_1");
    assert_eq!(web.add_cpus(3).await.unwrap().shape.cpus, 5);
    assert_eq!(
        web.add_memory(Bytes::gib(2)).await.unwrap().shape.memory,
        Bytes::gib(3)
    );
    let asked = fake.asked::<m::ResizeRequest>("Machine.Resize");
    assert_eq!((asked[0].cpus, asked[0].memory), (Some(5), None));
    assert_eq!((asked[1].cpus, asked[1].memory), (None, Some(3 << 30)));
    assert_eq!(
        fake.methods(),
        [
            "Machine.Get",
            "Machine.Resize",
            "Machine.Get",
            "Machine.Resize"
        ]
    );
}

#[tokio::test]
async fn a_variable_or_a_service_is_added_to_what_the_machine_has() {
    let (fake, client) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Running));
    let web = client.machine("mch_1");
    web.set_env("A", "1").await.unwrap();
    web.set_env("B", "2").await.unwrap();
    let last = fake
        .asked::<i::EnvironmentRequest>("Inside.Environment")
        .pop()
        .unwrap();
    let names: Vec<&String> = last.environment.as_ref().unwrap().env.keys().collect();
    assert_eq!(names.len(), 2);

    web.add_service(UsesService::new("metrics")).await.unwrap();
    web.add_service(UsesService::new("logs")).await.unwrap();
    web.add_service(UsesService::new("metrics").config("{}"))
        .await
        .unwrap();
    web.remove_service("logs").await.unwrap();
    let last = fake
        .asked::<i::ServicesRequest>("Inside.Services")
        .pop()
        .unwrap();
    assert_eq!(last.services.len(), 1);
    assert_eq!(last.services[0].config.as_deref(), Some("{}"));
}

#[tokio::test]
async fn a_device_without_a_name_gets_the_next_free_one() {
    let (fake, client) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Running));
    let web = client.machine("mch_1");
    web.add_block("dsk_a").mount_at("/a").await.unwrap();
    web.add_block("dsk_b").await.unwrap();
    web.add_net("net_2").await.unwrap();
    let names: Vec<String> = fake
        .asked::<m::PlugRequest>("Machine.Plug")
        .into_iter()
        .map(|plug| match plug.device.unwrap().kind.unwrap() {
            model::device::Kind::Block(block) => block.name,
            model::device::Kind::Net(net) => net.name,
        })
        .collect();
    assert_eq!(names, ["block0", "block1", "net0"]);
}

#[tokio::test]
async fn every_call_can_be_spawned() {
    let (_fake, client) = Fake::start().await;
    sends(&client.machines().list().into_future());
    sends(&client.machine("mch_1").hibernate().into_future());
    sends(&client.machine("mch_1").hibernate().wait());
    sends(&client.disks().from_image("x").into_future());
    sends(&client.machine("mch_1").add_block("dsk_1").into_future());
}
