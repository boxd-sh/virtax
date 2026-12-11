#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use std::time::Duration;

use fake::{Fake, lock, placed};
use virtax::{Error, Missing, Phase};
use virtax_client::api::cluster as c;
use virtax_machine::proto as model;

const WITHIN: Duration = Duration::from_secs(5);

fn changed(id: &str) -> c::event::What {
    c::event::What::Changed(c::Changed {
        of: c::changed::Of::Machine.into(),
        id: id.to_owned(),
        gone: false,
    })
}

#[tokio::test]
async fn until_waits_for_the_phase_however_the_machine_is_wanted_and_asks_nothing_of_it() {
    let (fake, client) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Running));
    fake.forget_calls();
    let waiting = tokio::spawn({
        let client = client.clone();
        async move { client.machine("mch_1").until(Phase::Stopped).await }
    });
    let reads = |fake: &Fake| {
        fake.methods()
            .iter()
            .filter(|method| *method == "Machine.Get")
            .count()
    };
    fake.seen(|fake| reads(fake) >= 1).await;
    fake.state.emit(changed("mch_1"));
    fake.seen(|fake| reads(fake) >= 2).await;
    assert!(
        !waiting.is_finished(),
        "a machine wanted running is still waited for until it stops"
    );
    fake.state.put(placed("mch_1", model::Phase::Stopped));
    fake.state.emit(changed("mch_1"));
    let stopped = tokio::time::timeout(WITHIN, waiting)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(stopped.phase, Phase::Stopped);
    assert!(
        fake.methods()
            .iter()
            .all(|method| method == "Machine.Get" || method == "Cluster.Events"),
        "nothing is asked of the machine: {:?}",
        fake.methods()
    );
}

#[tokio::test]
async fn a_machine_removed_while_it_is_waited_for_ends_the_wait_with_no_such_machine() {
    let (fake, client) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Running));
    let waiting = tokio::spawn({
        let client = client.clone();
        async move { client.machine("mch_1").until(Phase::Hibernated).await }
    });
    fake.seen(|fake| fake.methods().iter().any(|method| method == "Machine.Get"))
        .await;
    lock(&fake.state.machines).remove("mch_1");
    fake.state
        .emit(c::event::What::MachineRemoved(c::MachineRemoved {
            machine: "mch_1".to_owned(),
        }));
    let ended = tokio::time::timeout(WITHIN, waiting)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        ended,
        Err(Error::Missing(Missing::NoSuchMachine { .. }))
    ));
}
