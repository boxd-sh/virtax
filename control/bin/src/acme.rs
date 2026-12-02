use std::time::Duration;

use base64::Engine;
use instant_acme::{
    Account, AccountBuilder, AccountCredentials, AuthorizationStatus, ChallengeType, Error,
    ExternalAccountKey, Identifier, NewAccount, NewOrder, Order, OrderStatus, Problem, RetryPolicy,
};
use virtax_cluster::apply::proof_name;
use virtax_cluster::configuration::{Acme, Challenge};
use virtax_cluster::proto::{
    AcmeAccount, Certificate, DnsProof, Http01, Noted, Prove, Proved, change::Change,
};

use crate::api::Api;

const ROOT: &str = "VIRTAX_CONTROL_ACME_ROOT";
const SETTLE: Duration = Duration::from_secs(5);
const READY: RetryPolicy = RetryPolicy::new()
    .initial_delay(Duration::from_secs(2))
    .backoff(1.5)
    .timeout(Duration::from_secs(300));
const ISSUED: RetryPolicy = RetryPolicy::new()
    .initial_delay(Duration::from_secs(1))
    .backoff(1.5)
    .timeout(Duration::from_secs(120));

pub struct Got {
    pub chain: String,
    pub key: String,
}

fn way(challenge: Challenge) -> &'static str {
    match challenge {
        Challenge::Dns01 => "DNS (dns-01)",
        Challenge::Http01 => "HTTP (http-01)",
    }
}

fn kind_said(kind: &str) -> String {
    let kind = kind.rsplit(':').next().unwrap_or(kind);
    let words = match kind {
        "rateLimited" => "too many certificates were asked for these names lately",
        "dns" => "the authority could not look the name up",
        "connection" => "the authority could not reach the name to prove it",
        "unauthorized" => "the proof was not accepted",
        "incorrectResponse" => "the answer to the proof was not the one expected",
        "caa" => "the name's CAA record does not let this authority issue for it",
        "rejectedIdentifier" => "the authority does not issue for this name",
        "malformed" => "the authority could not read what was asked",
        "serverInternal" => "the authority had a fault of its own",
        "badNonce" | "badSignatureAlgorithm" | "badPublicKey" => {
            "the authority did not accept how the request was signed"
        }
        "accountDoesNotExist" => "the authority does not know the account",
        "externalAccountRequired" => "the authority needs an external account for this",
        _ => return format!("the authority refused it ({kind})"),
    };
    String::from(words)
}

fn said(problem: &Problem) -> String {
    let mut words = problem
        .detail
        .clone()
        .or_else(|| problem.r#type.as_deref().map(kind_said))
        .unwrap_or_else(|| String::from("the authority gave no reason"));
    for sub in &problem.subproblems {
        if let Some(detail) = &sub.detail {
            words.push_str("; ");
            words.push_str(detail);
        }
    }
    words
}

fn words(error: Error) -> String {
    match error {
        Error::Api(problem) => said(&problem),
        Error::Timeout(_) => String::from("the authority did not finish in time"),
        other => format!("the authority could not be reached: {other}"),
    }
}

fn builder() -> Result<AccountBuilder, String> {
    match std::env::var_os(ROOT) {
        Some(root) => Account::builder_with_root(root),
        None => Account::builder(),
    }
    .map_err(|error| format!("cannot make an ACME client: {error}"))
}

fn binding(issuer: &Acme) -> Result<Option<ExternalAccountKey>, String> {
    let Some(account) = &issuer.account else {
        return Ok(None);
    };
    let text = account.key.as_str().trim();
    let key = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text.trim_end_matches('='))
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(text))
        .map_err(|_| {
            format!(
                "the account binding of issuer {} is not a key in base64",
                issuer.name.as_str()
            )
        })?;
    Ok(Some(ExternalAccountKey::new(account.key_id.clone(), &key)))
}

static ACCOUNTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn account(api: &Api, issuer: &Acme) -> Result<Account, String> {
    let _one_at_a_time = ACCOUNTS.lock().await;
    let kept = api
        .state()
        .accounts
        .iter()
        .find(|account| {
            account.issuer == issuer.name.as_str() && account.directory == issuer.directory
        })
        .cloned();
    if let Some(kept) = kept {
        let plain = api
            .open(&kept.credentials)
            .map_err(|status| status.message().to_owned())?;
        let credentials: AccountCredentials = serde_json::from_slice(&plain)
            .map_err(|error| format!("the kept ACME account cannot be read: {error}"))?;
        return builder()?
            .from_credentials(credentials)
            .await
            .map_err(words);
    }
    let contact = issuer.email.as_ref().map(|email| format!("mailto:{email}"));
    let contacts: Vec<&str> = contact.iter().map(String::as_str).collect();
    let (account, credentials) = builder()?
        .create(
            &NewAccount {
                contact: &contacts,
                terms_of_service_agreed: true,
                only_return_existing: false,
            },
            issuer.directory.clone(),
            binding(issuer)?.as_ref(),
        )
        .await
        .map_err(words)?;
    let plain = serde_json::to_vec(&credentials)
        .map_err(|error| format!("the ACME account cannot be kept: {error}"))?;
    let sealed = api
        .seal(&plain)
        .map_err(|status| status.message().to_owned())?;
    api.propose::<Noted>(Change::AcmeAccount(AcmeAccount {
        issuer: issuer.name.as_str().to_owned(),
        directory: issuer.directory.clone(),
        credentials: sealed,
    }))
    .await
    .map_err(|status| format!("the ACME account is not recorded: {}", status.message()))?;
    tracing::info!(issuer = issuer.name.as_str(), "made the ACME account");
    Ok(account)
}

fn kind(challenge: Challenge) -> ChallengeType {
    match challenge {
        Challenge::Http01 => ChallengeType::Http01,
        Challenge::Dns01 => ChallengeType::Dns01,
    }
}

async fn proofs(order: &mut Order, challenge: Challenge) -> Result<Prove, String> {
    let mut prove = Prove::default();
    let mut authorizations = order.authorizations();
    while let Some(found) = authorizations.next().await {
        let mut authorization = found.map_err(words)?;
        match authorization.status {
            AuthorizationStatus::Pending => {}
            AuthorizationStatus::Valid => continue,
            AuthorizationStatus::Invalid => {
                return Err(String::from(
                    "the authority refused to let the name be proven",
                ));
            }
            AuthorizationStatus::Expired => {
                return Err(String::from(
                    "the authority's leave to prove the name ran out",
                ));
            }
            AuthorizationStatus::Revoked | AuthorizationStatus::Deactivated => {
                return Err(String::from(
                    "the authority took back its leave to prove the name",
                ));
            }
        }
        let Some(handle) = authorization.challenge(kind(challenge)) else {
            return Err(format!(
                "the authority does not let names be proven over {}",
                way(challenge)
            ));
        };
        let name = handle.identifier().to_string();
        let answer = handle.key_authorization();
        match challenge {
            Challenge::Dns01 => prove.dns.push(DnsProof {
                name: proof_name(&name),
                value: answer.dns_value(),
            }),
            Challenge::Http01 => prove.http.push(Http01 {
                token: handle.token.clone(),
                answer: answer.as_str().to_owned(),
                hostname: name,
                certificate: String::new(),
            }),
        }
    }
    Ok(prove)
}

async fn why_invalid(order: &mut Order) -> String {
    let mut found = Vec::new();
    let mut authorizations = order.authorizations();
    while let Some(Ok(authorization)) = authorizations.next().await {
        for challenge in &authorization.challenges {
            if let Some(problem) = &challenge.error {
                found.push(said(problem));
            }
        }
    }
    match found.is_empty() {
        true => String::from("the authority refused the order without saying why"),
        false => found.join("; "),
    }
}

async fn finish(order: &mut Order, challenge: Challenge) -> Result<Got, String> {
    let mut authorizations = order.authorizations();
    while let Some(found) = authorizations.next().await {
        let mut authorization = found.map_err(words)?;
        if authorization.status != AuthorizationStatus::Pending {
            continue;
        }
        if let Some(mut handle) = authorization.challenge(kind(challenge)) {
            handle.set_ready().await.map_err(words)?;
        }
    }
    match order.poll_ready(&READY).await.map_err(words)? {
        OrderStatus::Ready => {}
        OrderStatus::Invalid => return Err(why_invalid(order).await),
        _ => return Err(String::from("the authority did not get the order ready")),
    }
    let key = order.finalize().await.map_err(words)?;
    let chain = order.poll_certificate(&ISSUED).await.map_err(words)?;
    Ok(Got { chain, key })
}

pub async fn obtain(
    api: &Api,
    issuer: &Acme,
    certificate: &str,
    hostnames: &[String],
    challenge: Challenge,
) -> Result<Got, String> {
    let account = account(api, issuer).await?;
    let identifiers: Vec<Identifier> = hostnames
        .iter()
        .map(|name| Identifier::Dns(name.clone()))
        .collect();
    let mut order = account
        .new_order(&NewOrder::new(&identifiers))
        .await
        .map_err(words)?;
    let mut prove = proofs(&mut order, challenge).await?;
    let proving = !prove.dns.is_empty() || !prove.http.is_empty();
    if proving {
        prove.certificate = certificate.to_owned();
        api.propose::<Certificate>(Change::Prove(prove))
            .await
            .map_err(|status| format!("the proof cannot be put in place: {}", status.message()))?;
        tokio::time::sleep(SETTLE).await;
    }
    let got = finish(&mut order, challenge).await;
    if proving
        && let Err(status) = api
            .propose::<Certificate>(Change::Proved(Proved {
                certificate: certificate.to_owned(),
            }))
            .await
    {
        tracing::warn!(%status, certificate, "the proof is left in place");
    }
    got
}

#[cfg(test)]
mod words_tests {
    use super::*;

    #[test]
    fn what_the_authority_says_is_given_in_words_and_never_as_its_inner_form() {
        assert_eq!(
            kind_said("urn:ietf:params:acme:error:rateLimited"),
            "too many certificates were asked for these names lately"
        );
        assert_eq!(
            kind_said("urn:ietf:params:acme:error:dns"),
            "the authority could not look the name up"
        );
        assert_eq!(
            kind_said("urn:ietf:params:acme:error:somethingNew"),
            "the authority refused it (somethingNew)"
        );
        assert_eq!(way(Challenge::Dns01), "DNS (dns-01)");
        assert!(!kind_said("urn:ietf:params:acme:error:caa").contains("urn:"));
    }
}
