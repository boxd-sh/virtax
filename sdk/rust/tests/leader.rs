#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use std::time::Duration;

use fake::{Fake, failure};
use prost::Message;
use tonic::Code;
use virtax::{Class, Error, Unavailable};
use virtax_cluster_proto as cluster;

fn no_leader() -> tonic::Status {
    failure(
        Code::Unavailable,
        "no control node is leading right now",
        "virtax.cluster.NoLeader",
        cluster::NoLeader {}.encode_to_vec(),
    )
}

#[tokio::test]
async fn a_call_while_no_control_node_leads_is_made_again_and_then_fails_as_no_leader() {
    let (fake, client) = Fake::start().await;
    client
        .networks()
        .get("net_1")
        .await
        .expect("the fake answers");
    fake.forget_calls();
    fake.fail_always("Network.Get", no_leader);

    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let error = client.networks().get("net_1").await.expect_err("no leader");
    let waited = started.elapsed();

    assert!(
        matches!(error, Error::Unavailable(Unavailable::NoLeader)),
        "{error:?}"
    );
    assert_eq!(error.class(), Some(Class::Unavailable));
    assert_eq!(error.to_string(), "no control node is leading right now");
    let asked = fake
        .methods()
        .iter()
        .filter(|method| *method == "Network.Get")
        .count();
    assert!(asked > 1, "the call was made {asked} times");
    assert!(
        waited >= Duration::from_secs(9),
        "it gave up after {waited:?}"
    );
}
