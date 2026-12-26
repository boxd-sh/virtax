//! What a pairing says it is for is at most 512 bytes, which vx's longest
//! ("vx on" and a host name) is well under: longer is refused as over a
//! limit as the request comes in, and nothing is proposed.

use std::time::Duration;

use virtax_control_api::access::PairRequest;
use virtax_control_api::access::access_server::Access as _;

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
async fn a_pairing_whose_what_is_longer_than_it_may_be_is_refused_and_nothing_is_proposed() {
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
    let pair = |what: String| api.pair(tonic::Request::new(PairRequest { what: Some(what) }));
    let pairings = || {
        cluster
            .repository()
            .agreed()
            .1
            .table::<virtax_cluster::state::Pairings>()
            .len()
    };
    let longest = format!("vx on {}", "h".repeat(253));
    pair(longest).await.expect("vx's longest what is taken");
    assert_eq!(pairings(), 1);
    let refused = pair("w".repeat(1 << 20))
        .await
        .expect_err("a what of 1 MiB is refused");
    assert_eq!(refused.code(), tonic::Code::InvalidArgument, "{refused:?}");
    let told = crate::failure::detail_of::<virtax_machine::proto::OverLimit>(&refused)
        .expect("an OverLimit");
    assert_eq!(
        told.what(),
        virtax_machine::proto::over_limit::What::What,
        "naming what is over its limit"
    );
    assert_eq!(pairings(), 1, "nothing is proposed for it");
    cluster.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_is_refused_while_as_many_as_may_wait_are_waiting() {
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
    for _ in 0..super::WAITING_AT_MOST {
        pair().await.expect("a pairing while there is room");
    }
    let refused = pair().await.expect_err("one more is refused");
    assert_eq!(
        refused.code(),
        tonic::Code::ResourceExhausted,
        "{refused:?}"
    );
    assert_eq!(
        crate::failure::detail_name(&refused).as_deref(),
        Some("virtax.control.access.TooManyWaiting"),
        "{refused:?}"
    );
    assert_eq!(
        cluster
            .repository()
            .agreed()
            .1
            .table::<virtax_cluster::state::Pairings>()
            .len(),
        super::WAITING_AT_MOST,
        "nothing is proposed for it"
    );
    cluster.stop().await;
}
