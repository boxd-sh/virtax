#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use std::time::Duration;

use fake::{Fake, placed};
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
async fn a_watch_gives_the_machine_again_only_when_something_of_it_changed() {
    let (fake, client) = Fake::start().await;
    fake.state.put(placed("mch_1", model::Phase::Running));
    let mut watch = client.machine("mch_1").watch();
    let first = tokio::time::timeout(WITHIN, watch.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(first.name, "web");

    fake.state.emit(changed("mch_1"));
    fake.state.emit(changed("mch_1"));
    fake.seen(|fake| {
        fake.methods()
            .iter()
            .filter(|method| *method == "Machine.Get")
            .count()
            >= 3
    })
    .await;
    let mut renamed = placed("mch_1", model::Phase::Running);
    renamed.name = "api".to_owned();
    fake.state.put(renamed);
    fake.state.emit(changed("mch_1"));

    let next = tokio::time::timeout(WITHIN, watch.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        next.name, "api",
        "the reads after events that changed nothing were not given"
    );
    let reads = fake
        .methods()
        .iter()
        .filter(|method| *method == "Machine.Get")
        .count();
    assert!(
        reads >= 3,
        "the machine was read again after each event: {reads}"
    );
}
