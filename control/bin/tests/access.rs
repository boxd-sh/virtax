use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Form, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use tonic::Code;
use tonic::service::interceptor::InterceptedService;
use tonic::transport::Channel;
use virtax_control_api::PORT;
use virtax_control_api::access::access_client::AccessClient;
use virtax_control_api::access::{self, me_answer};
use virtax_control_api::cluster::{self, cluster_client::ClusterClient};
use virtax_control_api::network;
use virtax_control_api::network::network_client::NetworkClient;
use virtax_control_api::proof::Proof;
use virtax_program::testing::{Running, loopback, tcp};

const CLIENT: &str = "virtax";
const CONSOLE: &str = "https://console.virtax.test";

#[derive(Clone, Default)]
struct Provider {
    issuer: String,
    nonces: Arc<Mutex<HashMap<String, String>>>,
    people: Arc<Mutex<HashMap<String, (String, serde_json::Value)>>>,
}

async fn discovery(State(provider): State<Provider>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "issuer": provider.issuer,
        "authorization_endpoint": format!("{}/authorize", provider.issuer),
        "token_endpoint": format!("{}/token", provider.issuer),
    }))
}

async fn token(
    State(provider): State<Provider>,
    Form(form): Form<HashMap<String, String>>,
) -> Json<serde_json::Value> {
    let code = form.get("code").cloned().unwrap_or_default();
    let nonce = provider
        .nonces
        .lock()
        .expect("the provider's nonces are not poisoned")
        .get(&code)
        .cloned()
        .unwrap_or_default();
    let (email, verified) = provider
        .people
        .lock()
        .expect("the provider's people are not poisoned")
        .get(&code)
        .cloned()
        .unwrap_or_else(|| (String::from("ada@virtax.test"), serde_json::Value::Null));
    let exp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time runs forward")
        .as_secs()
        + 300;
    let claims = serde_json::json!({
        "iss": provider.issuer,
        "sub": "person-1",
        "aud": CLIENT,
        "exp": exp,
        "nonce": nonce,
        "email": email,
        "email_verified": verified,
        "name": "Ada",
    });
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    Json(serde_json::json!({
        "id_token": format!("e30.{payload}.c2ln"),
        "access_token": "a",
        "token_type": "Bearer",
    }))
}

type Proven = InterceptedService<Channel, Proof>;

fn access(api: &Channel, proof: &str) -> AccessClient<Proven> {
    AccessClient::with_interceptor(api.clone(), Proof::new(proof).expect("a proof travels"))
}

fn networks(api: &Channel, proof: &str) -> NetworkClient<Proven> {
    NetworkClient::with_interceptor(api.clone(), Proof::new(proof).expect("a proof travels"))
}

#[tokio::test]
async fn a_person_signs_in_makes_a_key_pairs_a_program_and_nothing_is_open_without_proof() {
    tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let directory = tempfile::tempdir().unwrap();
        let address = loopback();
        let provider_at = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0);
        let listener = tokio::net::TcpListener::bind(provider_at).await.unwrap();
        let provider = Provider {
            issuer: format!("http://{}", listener.local_addr().unwrap()),
            nonces: Arc::default(),
            people: Arc::default(),
        };
        let routes = Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/token", post(token))
            .with_state(provider.clone());
        tokio::spawn(async move { axum::serve(listener, routes).await });

        let config = directory.path().join("control.toml");
        std::fs::write(
            &config,
            format!(
                r#"
                [common]
                controls = [{{ name = "ctl-0", at = "{address}" }}]
                kek = "kek"
                node_key = "node-key"

                [common.sign_in]
                issuer = "{issuer}"
                client = "{CLIENT}"
                console = "{CONSOLE}"

                [own]
                name = "ctl-0"
                at = "{address}"
                listen = "{address}"
                keep = "{keep}"
                "#,
                issuer = provider.issuer,
                keep = directory.path().join("keep").display()
            ),
        )
        .unwrap();
        let mut running = Running::start(
            env!("CARGO_BIN_EXE_virtax-control"),
            &["--config", config.to_str().unwrap()],
        );
        let api = tcp(&mut running, SocketAddr::new(address.into(), PORT)).await;

        let unproven = NetworkClient::new(api.clone())
            .list(network::ListRequest::default())
            .await
            .unwrap_err();
        assert_eq!(unproven.code(), Code::PermissionDenied);
        let wrong = networks(&api, "vxs-wrong")
            .list(network::ListRequest::default())
            .await
            .unwrap_err();
        assert_eq!(wrong.code(), Code::PermissionDenied);

        let mut cluster = ClusterClient::new(api.clone());
        let mut leaders = cluster
            .leadership(cluster::LeadershipRequest {})
            .await
            .expect("which control node leads is told without proof")
            .into_inner();
        let first = tokio::time::timeout(std::time::Duration::from_secs(60), leaders.message())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(first.leader.unwrap().name, "ctl-0");
        let nodes = cluster.nodes(cluster::NodesRequest {}).await.unwrap_err();
        assert_eq!(nodes.code(), Code::PermissionDenied);

        let mut open = AccessClient::new(api.clone());
        let issuer = open
            .provider(access::ProviderRequest {})
            .await
            .unwrap()
            .into_inner();
        assert_eq!(issuer.issuer, provider.issuer);
        let begun = loop {
            match open.begin(access::BeginRequest {}).await {
                Ok(begun) => break begun.into_inner(),
                Err(status) if status.code() == Code::Unavailable => {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                Err(status) => panic!("begin failed: {status}"),
            }
        };
        let at = url::Url::parse(&begun.at).unwrap();
        let asked: HashMap<String, String> = at.query_pairs().into_owned().collect();
        assert_eq!(asked["client_id"], CLIENT);
        assert_eq!(asked["redirect_uri"], CONSOLE);
        assert_eq!(asked["state"], begun.attempt);
        provider
            .nonces
            .lock()
            .unwrap()
            .insert("code-1".to_owned(), asked["nonce"].clone());
        let session = open
            .finish(access::FinishRequest {
                attempt: begun.attempt.clone(),
                answer: format!("{CONSOLE}/?code=code-1&state={}", begun.attempt),
            })
            .await
            .unwrap()
            .into_inner();
        assert_eq!(session.person.as_ref().unwrap().email, "ada@virtax.test");
        let again = open
            .finish(access::FinishRequest {
                attempt: begun.attempt.clone(),
                answer: format!("{CONSOLE}/?code=code-1&state={}", begun.attempt),
            })
            .await
            .unwrap_err();
        assert_eq!(again.code(), Code::NotFound);

        let mut signed_in = access(&api, &session.token);
        let me = signed_in
            .me(access::MeRequest {})
            .await
            .unwrap()
            .into_inner();
        assert_eq!(me.person.unwrap().id, "person-1");
        assert_eq!(me.with, Some(me_answer::With::Session(true)));

        let not_given = |field: &str, refused: tonic::Status| {
            assert_eq!(
                refused.code(),
                Code::InvalidArgument,
                "{field}: {refused:?}"
            );
            assert_eq!(refused.message(), format!("the request leaves out {field}"));
            let detail: virtax_machine::refused::NotGiven =
                virtax_program::failure_detail(&refused, "virtax.NotGiven")
                    .expect("the refusal names the field");
            assert_eq!(detail.field, field);
        };
        not_given(
            "code",
            signed_in
                .pairing(access::PairingRequest::default())
                .await
                .unwrap_err(),
        );
        not_given(
            "code",
            signed_in
                .approve(access::ApproveRequest::default())
                .await
                .unwrap_err(),
        );
        not_given(
            "key",
            signed_in
                .update_key(access::UpdateKeyRequest::default())
                .await
                .unwrap_err(),
        );
        not_given(
            "key",
            signed_in
                .revoke_key(access::RevokeKeyRequest::default())
                .await
                .unwrap_err(),
        );

        let made = signed_in
            .create_key(access::CreateKeyRequest::default())
            .await
            .unwrap()
            .into_inner();
        let key = made.key.unwrap();
        let long = || {
            Some(virtax_machine::proto::Described {
                name: Some("n".repeat(129)),
                labels: None,
                tags: None,
            })
        };
        for refused in [
            signed_in
                .create_key(access::CreateKeyRequest {
                    expires: None,
                    described: long(),
                })
                .await
                .unwrap_err(),
            signed_in
                .update_key(access::UpdateKeyRequest {
                    key: key.id.clone(),
                    described: long(),
                })
                .await
                .unwrap_err(),
        ] {
            let over: virtax_machine::proto::OverLimit =
                virtax_program::failure_detail(&refused, "virtax.machine.OverLimit")
                    .expect("a name over the limit is OverLimit");
            assert_eq!(over.what(), virtax_machine::proto::over_limit::What::Name);
        }
        let mut with_key = access(&api, &made.secret);
        let me = with_key
            .me(access::MeRequest {})
            .await
            .unwrap()
            .into_inner();
        assert_eq!(me.with, Some(me_answer::With::Key(key.id.clone())));
        networks(&api, &made.secret)
            .list(network::ListRequest::default())
            .await
            .unwrap();
        let refused = with_key
            .create_key(access::CreateKeyRequest::default())
            .await
            .unwrap_err();
        assert_eq!(refused.code(), Code::PermissionDenied);
        let listed = signed_in
            .list_keys(access::ListKeysRequest::default())
            .await
            .unwrap()
            .into_inner();
        assert_eq!(listed.keys.len(), 1);

        let pairing = open
            .pair(access::PairRequest {
                what: Some("vx on build-7".to_owned()),
            })
            .await
            .unwrap()
            .into_inner();
        let waiting = signed_in
            .pairing(access::PairingRequest {
                code: pairing.code.clone(),
            })
            .await
            .unwrap()
            .into_inner();
        assert_eq!(waiting.what.as_deref(), Some("vx on build-7"));
        let mut paired = open.clone();
        let paired = tokio::spawn(async move {
            paired
                .paired(access::PairedRequest {
                    pairing: pairing.pairing,
                })
                .await
        });
        signed_in
            .approve(access::ApproveRequest { code: pairing.code })
            .await
            .unwrap();
        let program = paired.await.unwrap().unwrap().into_inner();
        networks(&api, &program.token)
            .list(network::ListRequest::default())
            .await
            .unwrap();

        signed_in
            .revoke_key(access::RevokeKeyRequest { key: key.id })
            .await
            .unwrap();
        let revoked = networks(&api, &made.secret)
            .list(network::ListRequest::default())
            .await
            .unwrap_err();
        assert_eq!(revoked.code(), Code::PermissionDenied);

        signed_in.sign_out(access::SignOutRequest {}).await.unwrap();
        let out = signed_in.me(access::MeRequest {}).await.unwrap_err();
        assert_eq!(out.code(), Code::PermissionDenied);

        drop((open, signed_in, with_key, api));
        assert!(running.stop().await.success());
    })
    .await
    .expect("the test finishes within two minutes");
}

#[tokio::test]
async fn only_the_people_the_configuration_admits_are_let_in() {
    let directory = tempfile::tempdir().unwrap();
    let address = loopback();
    let listener = tokio::net::TcpListener::bind(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0))
        .await
        .unwrap();
    let provider = Provider {
        issuer: format!("http://{}", listener.local_addr().unwrap()),
        nonces: Arc::default(),
        people: Arc::default(),
    };
    let routes = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/token", post(token))
        .with_state(provider.clone());
    tokio::spawn(async move { axum::serve(listener, routes).await });
    let config = directory.path().join("control.toml");
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = [{{ name = "ctl-0", at = "{address}" }}]
            kek = "kek"
            node_key = "node-key"

            [common.sign_in]
            issuer = "{issuer}"
            client = "{CLIENT}"
            console = "{CONSOLE}"
            admit = {{ emails = ["Ada@Elsewhere.test"], domains = ["virtax.test"] }}

            [own]
            name = "ctl-0"
            at = "{address}"
            listen = "{address}"
            keep = "{keep}"
            "#,
            issuer = provider.issuer,
            keep = directory.path().join("keep").display()
        ),
    )
    .unwrap();
    let mut running = Running::start(
        env!("CARGO_BIN_EXE_virtax-control"),
        &["--config", config.to_str().unwrap()],
    );
    let api = tcp(&mut running, SocketAddr::new(address.into(), PORT)).await;
    let mut open = AccessClient::new(api.clone());
    let people = [
        ("ada@elsewhere.test", serde_json::json!(true), true),
        ("grace@team.virtax.test", serde_json::json!("true"), true),
        ("BOB@VIRTAX.TEST", serde_json::json!(true), true),
        ("eve@elsewhere.test", serde_json::json!(true), false),
        ("mallory@virtax.test", serde_json::json!(false), false),
        ("trent@virtax.test", serde_json::Value::Null, false),
    ];
    for (n, (email, verified, admitted)) in people.into_iter().enumerate() {
        let begun = tokio::time::timeout(std::time::Duration::from_secs(60), async {
            loop {
                match open.begin(access::BeginRequest {}).await {
                    Ok(begun) => return begun.into_inner(),
                    Err(status) if status.code() == Code::Unavailable => {
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                    Err(status) => panic!("begin failed: {status}"),
                }
            }
        })
        .await
        .unwrap();
        let at = url::Url::parse(&begun.at).unwrap();
        let asked: HashMap<String, String> = at.query_pairs().into_owned().collect();
        let code = format!("code-{n}");
        provider
            .nonces
            .lock()
            .unwrap()
            .insert(code.clone(), asked["nonce"].clone());
        provider
            .people
            .lock()
            .unwrap()
            .insert(code.clone(), (email.to_owned(), verified));
        let finished = open
            .finish(access::FinishRequest {
                attempt: begun.attempt.clone(),
                answer: format!("{CONSOLE}/?code={code}&state={}", begun.attempt),
            })
            .await;
        match (admitted, finished) {
            (true, Ok(session)) => {
                assert_eq!(session.into_inner().person.unwrap().email, email);
            }
            (false, Err(status)) => {
                assert_eq!(status.code(), Code::PermissionDenied, "{email}");
                let detail: access::NotAdmitted =
                    virtax_program::failure_detail(&status, "virtax.control.access.NotAdmitted")
                        .unwrap();
                assert_eq!(detail.email, email);
            }
            (admitted, other) => panic!("{email}: admitted {admitted}, got {other:?}"),
        }
    }
    running.stop().await;
}

#[tokio::test]
async fn a_sign_in_and_a_pairing_outlast_a_restart_of_the_control_node() {
    let directory = tempfile::tempdir().unwrap();
    let address = loopback();
    let listener = tokio::net::TcpListener::bind(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0))
        .await
        .unwrap();
    let provider = Provider {
        issuer: format!("http://{}", listener.local_addr().unwrap()),
        nonces: Arc::default(),
        people: Arc::default(),
    };
    let routes = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/token", post(token))
        .with_state(provider.clone());
    tokio::spawn(async move { axum::serve(listener, routes).await });
    let config = directory.path().join("control.toml");
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = [{{ name = "ctl-0", at = "{address}" }}]
            kek = "kek"
            node_key = "node-key"

            [common.sign_in]
            issuer = "{issuer}"
            client = "{CLIENT}"
            console = "{CONSOLE}"

            [own]
            name = "ctl-0"
            at = "{address}"
            listen = "{address}"
            keep = "{keep}"
            "#,
            issuer = provider.issuer,
            keep = directory.path().join("keep").display()
        ),
    )
    .unwrap();
    let program = env!("CARGO_BIN_EXE_virtax-control");
    let start = || Running::start(program, &["--config", config.to_str().unwrap()]);
    let led = |api: Channel| async move {
        let mut open = AccessClient::new(api);
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            loop {
                match open.begin(access::BeginRequest {}).await {
                    Ok(begun) => return begun.into_inner(),
                    Err(status) if status.code() == Code::Unavailable => {
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                    Err(status) => panic!("begin failed: {status}"),
                }
            }
        })
        .await
        .unwrap()
    };

    let mut running = start();
    let api = tcp(&mut running, SocketAddr::new(address.into(), PORT)).await;
    let begun = led(api.clone()).await;
    let at = url::Url::parse(&begun.at).unwrap();
    let asked: HashMap<String, String> = at.query_pairs().into_owned().collect();
    provider
        .nonces
        .lock()
        .unwrap()
        .insert("code-1".to_owned(), asked["nonce"].clone());
    drop(api);
    assert!(running.stop().await.success());

    let mut running = start();
    let api = tcp(&mut running, SocketAddr::new(address.into(), PORT)).await;
    led(api.clone()).await;
    let mut open = AccessClient::new(api.clone());
    let session = open
        .finish(access::FinishRequest {
            attempt: begun.attempt.clone(),
            answer: format!("{CONSOLE}/?code=code-1&state={}", begun.attempt),
        })
        .await
        .expect("a sign-in begun before the restart finishes after it")
        .into_inner();
    let pairing = open
        .pair(access::PairRequest {
            what: Some("vx on build-7".to_owned()),
        })
        .await
        .unwrap()
        .into_inner();
    drop((api, open));
    assert!(running.stop().await.success());

    let mut running = start();
    let api = tcp(&mut running, SocketAddr::new(address.into(), PORT)).await;
    led(api.clone()).await;
    let mut signed_in = access(&api, &session.token);
    let waiting = signed_in
        .pairing(access::PairingRequest {
            code: pairing.code.clone(),
        })
        .await
        .expect("a pairing made before the restart is known after it")
        .into_inner();
    assert_eq!(waiting.what.as_deref(), Some("vx on build-7"));
    let mut paired = AccessClient::new(api.clone());
    let paired = tokio::spawn(async move {
        paired
            .paired(access::PairedRequest {
                pairing: pairing.pairing,
            })
            .await
    });
    signed_in
        .approve(access::ApproveRequest { code: pairing.code })
        .await
        .unwrap();
    let program = paired.await.unwrap().unwrap().into_inner();
    networks(&api, &program.token)
        .list(network::ListRequest::default())
        .await
        .unwrap();
    let again = AccessClient::new(api.clone())
        .finish(access::FinishRequest {
            attempt: begun.attempt.clone(),
            answer: format!("{CONSOLE}/?code=code-1&state={}", begun.attempt),
        })
        .await
        .unwrap_err();
    assert_eq!(again.code(), Code::NotFound);
    drop((api, signed_in));
    assert!(running.stop().await.success());
}
