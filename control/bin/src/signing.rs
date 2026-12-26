use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use tonic::{Code, Status};
use virtax_cluster::configuration::Provider;
use virtax_cluster::proto::Person;
use virtax_control_api::access::{NoSuchAttempt, NotAdmitted, Refused};

use crate::api::{Kind, new_id};
use crate::failure;

pub const ATTEMPT_LASTS: Duration = Duration::from_secs(600);

#[derive(Debug, Deserialize)]
struct Discovered {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
}

#[derive(Debug, Deserialize)]
struct Tokens {
    id_token: String,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

impl Audience {
    fn has(&self, client: &str) -> bool {
        match self {
            Self::One(one) => one == client,
            Self::Many(many) => many.iter().any(|one| one == client),
        }
    }
}

#[derive(Debug, Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    aud: Audience,
    azp: Option<String>,
    exp: u64,
    nonce: Option<String>,
    email: Option<String>,
    email_verified: Option<Verified>,
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Verified {
    Flag(bool),
    Text(String),
}

impl Verified {
    fn checked(&self) -> bool {
        match self {
            Self::Flag(flag) => *flag,
            Self::Text(text) => text.eq_ignore_ascii_case("true"),
        }
    }
}

fn not_admitted(email: &str) -> Status {
    failure::failure(
        Code::PermissionDenied,
        "the provider vouches for this person, and the configuration does not let them in",
        "virtax.control.access.NotAdmitted",
        &NotAdmitted {
            email: email.to_owned(),
        },
    )
}

#[derive(Clone)]
pub struct Signing {
    http: reqwest::Client,
}

/// How long a connection to the sign-in provider may take to open, and how
/// long one of its answers may take whole: past either it is answered as a
/// provider that does not answer, as one that cannot be reached is.
const PROVIDER_CONNECTS: Duration = Duration::from_secs(10);
const PROVIDER_ANSWERS: Duration = Duration::from_secs(30);

impl Default for Signing {
    fn default() -> Self {
        Self {
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(PROVIDER_CONNECTS)
                .timeout(PROVIDER_ANSWERS)
                .build()
                .unwrap_or_default(),
        }
    }
}

fn refused(why: impl std::fmt::Display) -> Status {
    tracing::info!(%why, "a sign-in was refused");
    failure::failure(
        Code::InvalidArgument,
        "the provider's answer does not vouch for anyone",
        "virtax.control.access.Refused",
        &Refused {},
    )
}

pub fn no_such_attempt() -> Status {
    failure::failure(
        Code::NotFound,
        "no such sign-in is under way; it may have taken too long",
        "virtax.control.access.NoSuchAttempt",
        &NoSuchAttempt {},
    )
}

fn unreachable(why: impl std::fmt::Display) -> Status {
    Status::unavailable(format!("the provider does not answer: {why}"))
}

/// Why no sign-in goes through a configured issuer that is not reached over
/// https: whoever is between this node and it could answer for anyone.
pub const ISSUER_NOT_HTTPS: &str =
    "the configured issuer is not reached over https: sign-in through it is refused";

/// Whether `at` is reached over https, or over plain http on this host's
/// loopback, where nothing is between.
fn safely_reached(at: &str) -> bool {
    let Ok(at) = url::Url::parse(at) else {
        return false;
    };
    match (at.scheme(), at.host()) {
        ("https", Some(_)) => true,
        ("http", Some(url::Host::Ipv4(address))) => address.is_loopback(),
        ("http", Some(url::Host::Ipv6(address))) => address.is_loopback(),
        _ => false,
    }
}

/// Whether sign-in can go through `provider`'s issuer: said at the start,
/// where a configuration that names another is still started.
pub fn issuer_reached_safely(provider: &Provider) -> bool {
    safely_reached(&provider.issuer)
}

fn same_issuer(one: &str, other: &str) -> bool {
    one.trim_end_matches('/') == other.trim_end_matches('/')
}

impl Signing {
    async fn discover(&self, provider: &Provider) -> Result<Discovered, Status> {
        if !issuer_reached_safely(provider) {
            return Err(Status::failed_precondition(ISSUER_NOT_HTTPS));
        }
        let at = format!(
            "{}/.well-known/openid-configuration",
            provider.issuer.trim_end_matches('/')
        );
        let discovered: Discovered = self
            .http
            .get(at)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(unreachable)?
            .json()
            .await
            .map_err(unreachable)?;
        if !same_issuer(&discovered.issuer, &provider.issuer) {
            return Err(unreachable("its configuration names another issuer"));
        }
        if !safely_reached(&discovered.authorization_endpoint)
            || !safely_reached(&discovered.token_endpoint)
        {
            return Err(unreachable("it names an endpoint not reached over https"));
        }
        Ok(discovered)
    }

    pub async fn begin(&self, provider: &Provider) -> Result<(String, String, String), Status> {
        let discovered = self.discover(provider).await?;
        let attempt = new_id(Kind::Attempt)?;
        let nonce = new_id(Kind::Nonce)?;
        let mut at = url::Url::parse(&discovered.authorization_endpoint).map_err(unreachable)?;
        at.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &provider.client)
            .append_pair("redirect_uri", &provider.console)
            .append_pair("scope", "openid email profile")
            .append_pair("state", &attempt)
            .append_pair("nonce", &nonce);
        Ok((attempt, at.to_string(), nonce))
    }

    pub async fn finish(
        &self,
        provider: &Provider,
        attempt: &str,
        nonce: &str,
        answer: &str,
    ) -> Result<Person, Status> {
        let answer = url::Url::parse(answer).map_err(refused)?;
        let query: BTreeMap<String, String> = answer.query_pairs().into_owned().collect();
        if query.get("state").map(String::as_str) != Some(attempt) {
            return Err(refused("the answer is for another sign-in"));
        }
        let code = query
            .get("code")
            .ok_or_else(|| refused("the answer has no code"))?;
        let discovered = self.discover(provider).await?;
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", provider.console.as_str()),
            ("client_id", provider.client.as_str()),
        ];
        if let Some(secret) = &provider.secret {
            form.push(("client_secret", secret.expose()));
        }
        let tokens: Tokens = self
            .http
            .post(&discovered.token_endpoint)
            .form(&form)
            .send()
            .await
            .map_err(unreachable)?
            .error_for_status()
            .map_err(refused)?
            .json()
            .await
            .map_err(|error| match error.is_timeout() {
                true => unreachable(error),
                false => refused(error),
            })?;
        let payload = tokens
            .id_token
            .split('.')
            .nth(1)
            .ok_or_else(|| refused("the id token is not a JWT"))?;
        let claims: Claims =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).map_err(refused)?)
                .map_err(refused)?;
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        if !same_issuer(&claims.iss, &provider.issuer)
            || !claims.aud.has(&provider.client)
            || claims
                .azp
                .as_deref()
                .is_some_and(|azp| azp != provider.client)
            || claims.exp <= now
            || claims.nonce.as_deref() != Some(nonce)
        {
            return Err(refused("the id token is not for this sign-in"));
        }
        let email = claims.email.unwrap_or_default();
        if let Some(admit) = &provider.admit {
            let checked = claims
                .email_verified
                .as_ref()
                .is_some_and(Verified::checked);
            if !checked || !admit.lets_in(&email) {
                return Err(not_admitted(&email));
            }
        }
        Ok(Person {
            id: claims.sub,
            email,
            name: claims.name,
        })
    }
}

#[cfg(test)]
mod tests;
