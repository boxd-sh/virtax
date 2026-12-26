//! A sign-in is vouched for only by the configured issuer, reached over
//! https or on this host's loopback, and only for this client.

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use tonic::Code;

use super::{ISSUER_NOT_HTTPS, Signing};

const CLIENT: &str = "virtax";

/// What a provider answers: its discovery, and the claims of its id token.
#[derive(Clone, Default)]
struct Answers {
    at: String,
    issuer: String,
    token_endpoint: Option<String>,
    iss: Option<String>,
    azp: Option<String>,
    redirect_to: Option<String>,
    nonce: Arc<Mutex<String>>,
}

async fn discovery(State(answers): State<Answers>) -> Response {
    if let Some(to) = &answers.redirect_to {
        return Redirect::temporary(&format!("{to}/.well-known/openid-configuration"))
            .into_response();
    }
    Json(serde_json::json!({
        "issuer": answers.issuer,
        "authorization_endpoint": format!("{}/authorize", answers.at),
        "token_endpoint": answers.token_endpoint.clone().unwrap_or_else(|| format!("{}/token", answers.at)),
    }))
    .into_response()
}

async fn token(State(answers): State<Answers>) -> Json<serde_json::Value> {
    let nonce = answers.nonce.lock().expect("not poisoned").clone();
    let mut claims = serde_json::json!({
        "iss": answers.iss.clone().unwrap_or_else(|| answers.issuer.clone()),
        "sub": "person-1",
        "aud": CLIENT,
        "exp": 4_000_000_000_u64,
        "nonce": nonce,
        "email": "ada@virtax.test",
    });
    if let Some(azp) = &answers.azp {
        claims["azp"] = serde_json::json!(azp);
    }
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    Json(serde_json::json!({ "id_token": format!("e30.{payload}.c2ln") }))
}

/// A provider on this host's loopback: its address, and what it answers,
/// `answer` given that address.
async fn provider(answer: impl FnOnce(&str) -> Answers) -> (String, Answers) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port");
    let at = format!("http://{}", listener.local_addr().expect("its address"));
    let answers = Answers {
        at: at.clone(),
        ..answer(&at)
    };
    let router = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/token", post(token))
        .with_state(answers.clone());
    tokio::spawn(async move { axum::serve(listener, router).await });
    (at, answers)
}

/// Signing as a control node has it, its crypto provider installed.
fn signing() -> Signing {
    let _ = rustls::crypto::ring::default_provider().install_default();
    Signing::default()
}

fn configured(issuer: &str) -> virtax_cluster::configuration::Provider {
    toml::from_str(&format!(
        "issuer = \"{issuer}\"\nclient = \"{CLIENT}\"\nconsole = \"https://console.virtax.test\""
    ))
    .expect("the provider reads")
}

/// A sign-in through the issuer at `issuer`, begun and finished.
async fn signed_in(
    issuer: &str,
    answers: &Answers,
) -> Result<virtax_cluster::proto::Person, tonic::Status> {
    let signing = signing();
    let provider = configured(issuer);
    let (attempt, _, nonce) = signing.begin(&provider).await?;
    *answers.nonce.lock().expect("not poisoned") = nonce.clone();
    signing
        .finish(
            &provider,
            &attempt,
            &nonce,
            &format!("https://console.virtax.test/?state={attempt}&code=c"),
        )
        .await
}

#[tokio::test]
async fn the_configured_issuer_vouches_for_whom_it_names() {
    let (at, answers) = provider(|at| Answers {
        issuer: at.to_owned(),
        ..Default::default()
    })
    .await;
    let person = signed_in(&at, &answers).await.expect("signed in");
    assert_eq!(person.id, "person-1");
    let (at, answers) = provider(|at| Answers {
        issuer: at.to_owned(),
        azp: Some(String::from(CLIENT)),
        ..Default::default()
    })
    .await;
    signed_in(&at, &answers)
        .await
        .expect("signed in, the token's party being this client");
}

#[tokio::test]
async fn a_configuration_that_names_another_issuer_vouches_for_no_one() {
    let (at, answers) = provider(|_| Answers {
        issuer: String::from("https://accounts.elsewhere.test"),
        ..Default::default()
    })
    .await;
    assert!(signed_in(&at, &answers).await.is_err());
}

#[tokio::test]
async fn a_token_from_another_issuer_or_for_another_party_vouches_for_no_one() {
    let (at, answers) = provider(|at| Answers {
        issuer: at.to_owned(),
        iss: Some(String::from("https://accounts.elsewhere.test")),
        ..Default::default()
    })
    .await;
    assert!(signed_in(&at, &answers).await.is_err());
    let (at, answers) = provider(|at| Answers {
        issuer: at.to_owned(),
        azp: Some(String::from("another-client")),
        ..Default::default()
    })
    .await;
    assert!(signed_in(&at, &answers).await.is_err());
}

#[tokio::test]
async fn a_configuration_found_elsewhere_than_the_issuer_is_not_followed() {
    let nonce = Arc::new(Mutex::new(String::new()));
    let (elsewhere, _) = provider(|at| Answers {
        issuer: at.to_owned(),
        nonce: Arc::clone(&nonce),
        ..Default::default()
    })
    .await;
    let (at, answers) = provider(|at| Answers {
        issuer: at.to_owned(),
        redirect_to: Some(elsewhere.clone()),
        nonce,
        ..Default::default()
    })
    .await;
    assert!(signed_in(&at, &answers).await.is_err());
}

#[tokio::test]
async fn an_endpoint_not_reached_over_https_is_not_asked() {
    let (at, answers) = provider(|at| Answers {
        issuer: at.to_owned(),
        token_endpoint: Some(String::from("http://192.0.2.7/token")),
        ..Default::default()
    })
    .await;
    let _ = answers;
    assert!(
        signing().begin(&configured(&at)).await.is_err(),
        "no sign-in is begun with a provider that names such an endpoint"
    );
}

#[tokio::test]
async fn an_issuer_not_reached_over_https_is_refused_at_once_saying_so() {
    let refused = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        signing().begin(&configured("http://192.0.2.7")),
    )
    .await
    .expect("refused at once, nothing asked of it")
    .expect_err("refused");
    assert_eq!(refused.code(), Code::FailedPrecondition);
    assert_eq!(refused.message(), ISSUER_NOT_HTTPS);
}
