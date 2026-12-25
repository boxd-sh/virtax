//! Calls that need no proof and propose a change, a sign-in's begin and a
//! pairing, are worked on at most 64 at once on a node, both together: the
//! rest wait their turn.

use std::time::Duration;

use virtax_control_api::access::PairRequest;
use virtax_control_api::access::access_server::Access as _;

use super::{UNPROVEN, UNPROVEN_AT_ONCE};

/// A control node of its own, alone in its cluster, with a sign-in
/// provider: a pairing is proposed and answered on it.
async fn control_node(keep: &std::path::Path) -> std::sync::Arc<virtax_cluster::Cluster> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let [_, b, c, _] = virtax_program::testing::loopback().octets();
    let address = std::net::Ipv4Addr::new(127, b, c, 1);
    let common: virtax_cluster::Common = toml::from_str(&format!(
        "controls = [{{ name = \"ctl-0\", at = \"{address}\" }}]\nkek = \"kek\"\nnode_key = \"node\"\nsign_in = {{ issuer = \"https://accounts.example\", client = \"c\", console = \"https://console.example\" }}"
    ))
    .expect("the configuration reads");
    std::sync::Arc::new(
        virtax_cluster::Cluster::start(
            virtax_cluster::Node::Control(common.controls[0].clone()),
            common,
            &keep.join("ctl-0"),
        )
        .await
        .expect("the node starts"),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_beyond_the_calls_with_no_proof_at_once_waits_its_turn() {
    let keep = tempfile::tempdir().expect("a directory");
    let cluster = control_node(keep.path()).await;
    tokio::time::timeout(Duration::from_secs(20), async {
        while !cluster.is_leader() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("it leads");
    let api = crate::api::Api::new(std::sync::Arc::clone(&cluster));
    let pair = || {
        api.pair(tonic::Request::new(PairRequest {
            what: Some(String::from("vx on a computer")),
        }))
    };
    tokio::time::timeout(Duration::from_secs(20), pair())
        .await
        .expect("a pairing alone is answered")
        .expect("and made");
    let held = UNPROVEN
        .acquire_many(UNPROVEN_AT_ONCE as u32)
        .await
        .expect("the turns are open");
    let waiting = tokio::time::timeout(Duration::from_millis(500), pair()).await;
    assert!(
        waiting.is_err(),
        "with {UNPROVEN_AT_ONCE} calls with no proof on their way, one more waits its turn"
    );
    drop(held);
    tokio::time::timeout(Duration::from_secs(20), pair())
        .await
        .expect("once a turn is free it is answered")
        .expect("and made");
    cluster.stop().await;
}
