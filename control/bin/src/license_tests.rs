use std::time::{Duration, SystemTime};

use serde_json::json;
use virtax_cluster::configuration::UsageReports;
use virtax_control_api::usage_reports::Because;
use virtax_license::{At, ClusterId, Keys, Licensed, Rejection, Terms};

use super::seen;

#[path = "../../license/tests/sign/mod.rs"]
mod sign;

const CLUSTER: &str = "00112233445566778899aabbccddeeff";

fn evaluation(cluster: Option<&str>) -> String {
    let mut payload = sign::payload();
    payload.id = (0..16).rev().collect();
    payload.issued = 1_767_225_600;
    payload.expires = 1_769_817_599;
    payload.grace_days = 0;
    payload.terms = Terms::Evaluation.number();
    payload.features = Vec::new();
    payload.cluster = cluster.map(str::to_owned);
    sign::text(&payload)
}

fn shaped(cluster: Option<&virtax_license::ClusterId>, licensed: &Licensed) -> serde_json::Value {
    virtax_client::shape::answer(
        &seen(cluster, licensed),
        "virtax.control.license.LicenseSeen",
    )
}

#[test]
fn no_license_and_no_id_is_the_state_alone() {
    assert_eq!(shaped(None, &Licensed::None), json!({"state": "none"}));
}

#[test]
fn a_license_not_taken_says_why_and_nothing_of_its_text() {
    let cluster = "00112233445566778899aabbccddeeff".parse().expect("an id");
    assert_eq!(
        shaped(Some(&cluster), &Licensed::Rejected(Rejection::BadSignature)),
        json!({"cluster": "00112233445566778899aabbccddeeff", "state": "rejected", "why": "bad-signature"})
    );
    assert_eq!(
        shaped(
            Some(&cluster),
            &Licensed::Rejected(Rejection::UnboundEvaluation)
        ),
        json!({"cluster": "00112233445566778899aabbccddeeff", "state": "rejected", "why": "unbound-evaluation"})
    );
}

#[test]
fn a_license_that_stands_says_everything_it_names() {
    let cluster: ClusterId = CLUSTER.parse().expect("an id");
    let licensed = Keys::DEBUG.licensed(
        Some(&evaluation(Some(CLUSTER))),
        Some(&cluster),
        At(1_797_206_400),
    );
    assert_eq!(
        shaped(Some(&cluster), &licensed),
        json!({
            "cluster": CLUSTER,
            "state": "expired",
            "license": {
                "id": "0f0e0d0c0b0a09080706050403020100",
                "licensee": "Example-Ltd",
                "issued": "2026-01-01T00:00:00Z",
                "expires": "2026-01-30T23:59:59Z",
                "grace": 0,
                "terms": "evaluation",
                "cluster": CLUSTER,
                "features": [],
            },
        })
    );
    let opt_out = Keys::DEBUG.licensed(
        Some(include_str!("../../license/tests/vectors/opt-out.txt")),
        None,
        At(1_797_206_400),
    );
    assert_eq!(
        shaped(None, &opt_out)["license"]["features"],
        json!(["usage-reports-opt-out"])
    );
    assert_eq!(shaped(None, &opt_out)["license"]["terms"], "commercial");
    let no_terms = Keys::DEBUG.licensed(
        Some(include_str!("../../license/tests/vectors/no-terms.txt")),
        None,
        At(1_797_206_400),
    );
    assert!(shaped(None, &no_terms)["license"].get("terms").is_none());
}

#[test]
fn no_license_is_proposed_below_the_sixth_rules() {
    let at = |rules| {
        virtax_cluster::state::State::from(virtax_cluster::proto::State {
            rules,
            ..Default::default()
        })
    };
    assert!(!super::proposes(&at(5)));
    assert!(super::proposes(&at(6)));
}

#[test]
fn an_evaluation_installed_without_a_cluster_before_this_build_stands_rejected_and_reports_go_on() {
    let text = evaluation(None);
    let cluster: ClusterId = CLUSTER.parse().expect("an id");
    assert_eq!(
        Keys::DEBUG.read(&text, Some(&cluster)),
        Err(Rejection::UnboundEvaluation),
        "this build takes no such text"
    );
    let state = virtax_cluster::state::State::from(virtax_cluster::proto::State {
        rules: 6,
        id: cluster.bytes().to_vec(),
        license: text.clone(),
        ..Default::default()
    });
    let held = super::held(&state);
    assert_eq!(
        held.text.as_deref(),
        Some(text.as_str()),
        "the state keeps it"
    );
    let licensed = super::licensed(
        &held,
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_768_000_000),
    );
    assert_eq!(licensed, Licensed::Rejected(Rejection::UnboundEvaluation));
    assert_eq!(
        shaped(held.cluster.as_ref(), &licensed),
        json!({"cluster": CLUSTER, "state": "rejected", "why": "unbound-evaluation"})
    );
    assert_eq!(
        crate::reports::because(&held, &licensed, UsageReports::Sent),
        Because::NotTurnedOff
    );
    assert_eq!(
        virtax_client::shape::answer(
            &crate::usage::license(&licensed),
            "virtax.control.usage_reports.ReportLicense"
        ),
        json!({"state": "rejected"})
    );
    let shown = format!("{licensed:?} {}", shaped(held.cluster.as_ref(), &licensed));
    assert!(!shown.contains(&text[12..40]), "{shown}");
}
