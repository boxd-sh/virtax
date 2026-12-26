//! Calls that need no proof and propose a change, a sign-in's begin and a
//! pairing, are worked on at most 64 at once on a node, both together: the
//! rest wait their turn.

use std::time::Duration;

use virtax_control_api::access::access_server::Access as _;
use virtax_control_api::access::{BeginRequest, FinishRequest, PairRequest};

use super::{DISCOVERING, UNPROVEN, UNPROVEN_AT_ONCE};

/// A control node of its own, alone in its cluster, with a sign-in
/// provider: a pairing is proposed and answered on it.
async fn control_node(keep: &std::path::Path) -> std::sync::Arc<virtax_cluster::Cluster> {
    control_node_with(keep, "https://accounts.example").await
}

/// A control node as [`control_node`], its sign-in provider at `issuer`.
async fn control_node_with(
    keep: &std::path::Path,
    issuer: &str,
) -> std::sync::Arc<virtax_cluster::Cluster> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let [_, b, c, _] = virtax_program::testing::loopback().octets();
    let address = std::net::Ipv4Addr::new(127, b, c, 1);
    let common: virtax_cluster::Common = toml::from_str(&format!(
        "controls = [{{ name = \"ctl-0\", at = \"{address}\" }}]\nkek = \"kek\"\nnode_key = \"node\"\nsign_in = {{ issuer = \"{issuer}\", client = \"c\", console = \"https://console.example\" }}"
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

/// Held by each test that has begins wait on its provider: they fill the
/// turns of [`DISCOVERING`], which the whole test binary shares.
static FILLING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Waits, bounded, until `taken` of the turns of [`DISCOVERING`] are taken.
async fn discovering(taken: usize) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while UNPROVEN_AT_ONCE - DISCOVERING.available_permits() != taken {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{taken} sign-ins come to ask their provider"));
}

/// A sign-in provider that takes every connection and never answers.
async fn provider_that_hangs() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let at = listener.local_addr().expect("its address");
    let held = tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((connection, _)) = listener.accept().await {
            open.push(connection);
        }
    });
    (format!("http://{at}"), held)
}

async fn leading(cluster: &virtax_cluster::Cluster) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !cluster.is_leader() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("it leads");
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_ins_waiting_on_a_provider_that_hangs_hold_no_turn_from_a_pairing() {
    let _filling = FILLING.lock().await;
    discovering(0).await;
    let keep = tempfile::tempdir().expect("a directory");
    let (issuer, _provider) = provider_that_hangs().await;
    let cluster = control_node_with(keep.path(), &issuer).await;
    leading(&cluster).await;
    let api = std::sync::Arc::new(crate::api::Api::new(std::sync::Arc::clone(&cluster)));
    let mut begins = Vec::new();
    for _ in 0..UNPROVEN_AT_ONCE {
        let api = std::sync::Arc::clone(&api);
        begins.push(tokio::spawn(async move {
            api.begin(tonic::Request::new(BeginRequest {})).await
        }));
    }
    discovering(UNPROVEN_AT_ONCE).await;
    tokio::time::timeout(
        Duration::from_secs(5),
        api.pair(tonic::Request::new(PairRequest {
            what: Some(String::from("vx on a computer")),
        })),
    )
    .await
    .expect("a pairing is answered while the sign-ins wait on their provider")
    .expect("and made");
    for begin in begins {
        begin.abort();
    }
    cluster.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finish_of_a_sign_in_the_cluster_does_not_have_proposes_nothing() {
    let keep = tempfile::tempdir().expect("a directory");
    let cluster = control_node(keep.path()).await;
    leading(&cluster).await;
    let api = crate::api::Api::new(std::sync::Arc::clone(&cluster));
    let (before, _) = cluster.repository().agreed();
    let refused = api
        .finish(tonic::Request::new(FinishRequest {
            attempt: String::from("att_none"),
            answer: String::from("https://console.example/?state=att_none&code=c"),
        }))
        .await
        .expect_err("no such sign-in");
    assert_eq!(
        crate::failure::detail_name(&refused).as_deref(),
        Some("virtax.control.access.NoSuchAttempt"),
        "{refused:?}"
    );
    let (after, _) = cluster.repository().agreed();
    assert_eq!(after, before, "nothing was proposed for it");
    cluster.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finish_waits_for_its_sign_in_whatever_pairings_are_waited_for() {
    let keep = tempfile::tempdir().expect("a directory");
    let cluster = control_node(keep.path()).await;
    leading(&cluster).await;
    let api = std::sync::Arc::new(crate::api::Api::new(std::sync::Arc::clone(&cluster)));
    // As many unseen pairings waited for as may be.
    super::UNSEEN_WAITING.fetch_add(super::UNSEEN_AT_ONCE, std::sync::atomic::Ordering::AcqRel);
    let finishing = tokio::spawn({
        let api = std::sync::Arc::clone(&api);
        async move {
            api.finish(tonic::Request::new(FinishRequest {
                attempt: String::from("att_soon"),
                answer: String::from("https://console.example/?state=att_soon&code=c"),
            }))
            .await
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let begun = virtax_cluster::proto::Change {
        change: Some(virtax_cluster::proto::change::Change::BeginSignIn(
            virtax_cluster::proto::BeginSignIn {
                attempt: Some(virtax_cluster::proto::SignInAttempt {
                    id: String::from("att_soon"),
                    nonce: String::from("n"),
                    until: Some(prost_types::Timestamp::from(
                        std::time::SystemTime::now() + Duration::from_secs(600),
                    )),
                }),
                made: Some(prost_types::Timestamp::from(std::time::SystemTime::now())),
            },
        )),
    };
    cluster.proposer().propose(begun).await.expect("begun");
    let finished = finishing.await.expect("it ran");
    super::UNSEEN_WAITING.fetch_sub(super::UNSEEN_AT_ONCE, std::sync::atomic::Ordering::AcqRel);
    let refused = finished.expect_err("the provider is not there to redeem the code");
    assert_ne!(
        crate::failure::detail_name(&refused).as_deref(),
        Some("virtax.control.access.NoSuchAttempt"),
        "the sign-in that came while it waited is taken, not refused as none: {refused:?}"
    );
    cluster.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_ins_asking_the_provider_are_at_most_as_many_as_the_calls_with_no_proof() {
    let _filling = FILLING.lock().await;
    discovering(0).await;
    let keep = tempfile::tempdir().expect("a directory");
    let (issuer, _provider) = provider_that_hangs().await;
    let cluster = control_node_with(keep.path(), &issuer).await;
    leading(&cluster).await;
    let api = std::sync::Arc::new(crate::api::Api::new(std::sync::Arc::clone(&cluster)));
    let mut begins = Vec::new();
    for _ in 0..UNPROVEN_AT_ONCE {
        let api = std::sync::Arc::clone(&api);
        begins.push(tokio::spawn(async move {
            api.begin(tonic::Request::new(BeginRequest {})).await
        }));
    }
    discovering(UNPROVEN_AT_ONCE).await;
    let one_more = tokio::time::timeout(
        Duration::from_secs(1),
        api.begin(tonic::Request::new(BeginRequest {})),
    )
    .await
    .expect("one more is answered at once")
    .expect_err("and refused");
    assert_eq!(
        crate::failure::detail_name(&one_more).as_deref(),
        Some("virtax.control.access.TooManyWaiting"),
        "{one_more:?}"
    );
    for begin in begins {
        begin.abort();
    }
    cluster.stop().await;
}
