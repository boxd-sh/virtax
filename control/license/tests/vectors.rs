#![cfg(debug_assertions)]

use virtax_license::{At, ClusterId, Feature, Keys, License, Licensed, Rejection, Terms};

const OPT_OUT: &str = include_str!("vectors/opt-out.txt");
const NO_FEATURES: &str = include_str!("vectors/no-features.txt");
const NONCOMMERCIAL: &str = include_str!("vectors/noncommercial.txt");
const UNKNOWN_FEATURE: &str = include_str!("vectors/unknown-feature.txt");
const BOUND_CLUSTER: &str = include_str!("vectors/bound-cluster.txt");
const EXPIRED: &str = include_str!("vectors/expired.txt");
const EXPIRED_BOUND: &str = include_str!("vectors/expired-bound.txt");
const UNKNOWN_TERMS: &str = include_str!("vectors/unknown-terms.txt");
const NO_TERMS: &str = include_str!("vectors/no-terms.txt");
const ISSUED: At = At(1_797_206_400);
const EXPIRES: At = At(4_102_531_199);

fn bound() -> ClusterId {
    "00112233445566778899aabbccddeeff"
        .parse()
        .expect("a cluster id")
}

fn other() -> ClusterId {
    "ffeeddccbbaa99887766554433221100"
        .parse()
        .expect("a cluster id")
}

fn read(text: &str) -> License {
    Keys::DEBUG.read(text, None).expect("taken")
}

fn assert_common(license: &License, grace_days: u32) {
    assert_eq!(license.id.to_string(), "000102030405060708090a0b0c0d0e0f");
    assert_eq!(license.licensee, "Example-Ltd");
    assert_eq!((license.issued, license.expires), (ISSUED, EXPIRES));
    assert_eq!(license.grace_days, grace_days);
}

#[test]
fn opt_out_reads_for_any_cluster_with_its_feature_and_terms() {
    for cluster in [None, Some(bound()), Some(other())] {
        let license = Keys::DEBUG.read(OPT_OUT, cluster.as_ref()).expect("taken");
        assert_common(&license, 30);
        assert_eq!(license.terms, Some(Terms::Commercial));
        assert_eq!(license.cluster, None);
        assert_eq!(license.features, [Feature::UsageReportsOptOut]);
    }
}

#[test]
fn no_features_reads_with_none_and_no_grace() {
    let license = read(NO_FEATURES);
    assert_common(&license, 0);
    assert_eq!(license.terms, Some(Terms::SmallCompany));
    assert!(license.features.is_empty());
}

#[test]
fn noncommercial_reads_with_its_terms() {
    let license = read(NONCOMMERCIAL);
    assert_common(&license, 30);
    assert_eq!(license.terms, Some(Terms::Noncommercial));
    assert!(license.features.is_empty());
}

#[test]
fn an_unknown_feature_is_passed_over() {
    let license = read(UNKNOWN_FEATURE);
    assert_common(&license, 30);
    assert_eq!(license.terms, Some(Terms::Commercial));
    assert!(license.features.is_empty());
}

#[test]
fn unknown_terms_or_none_are_not_there_and_the_license_is_taken() {
    for text in [UNKNOWN_TERMS, NO_TERMS] {
        let license = read(text);
        assert_common(&license, 30);
        assert_eq!(license.terms, None);
        assert!(license.features.is_empty());
    }
}

#[test]
fn a_bound_license_is_taken_only_in_its_cluster() {
    let license = Keys::DEBUG
        .read(BOUND_CLUSTER, Some(&bound()))
        .expect("taken");
    assert_common(&license, 30);
    assert_eq!(license.cluster, Some(bound()));
    assert_eq!(license.terms, Some(Terms::Commercial));
    assert_eq!(license.features, [Feature::UsageReportsOptOut]);
    assert_eq!(
        Keys::DEBUG.read(BOUND_CLUSTER, Some(&other())),
        Err(Rejection::OtherCluster)
    );
    assert_eq!(
        Keys::DEBUG.read(BOUND_CLUSTER, None),
        Err(Rejection::OtherCluster)
    );
}

#[test]
fn the_expired_vector_is_an_evaluation_that_names_no_cluster_and_is_taken_nowhere() {
    for cluster in [Some(&bound()), None] {
        assert_eq!(
            Keys::DEBUG.read(EXPIRED, cluster),
            Err(Rejection::UnboundEvaluation)
        );
        assert_eq!(
            Keys::DEBUG.licensed(Some(EXPIRED), cluster, At(1_769_817_600)),
            Licensed::Rejected(Rejection::UnboundEvaluation)
        );
    }
    assert_eq!(
        Keys::DEBUG.read_for_any_cluster(EXPIRED),
        Err(Rejection::UnboundEvaluation)
    );
}

#[test]
fn an_expired_evaluation_bound_to_its_cluster_reads_there_and_stands_expired() {
    let license = Keys::DEBUG
        .read(EXPIRED_BOUND, Some(&bound()))
        .expect("taken in its own cluster");
    assert_eq!(license.id.to_string(), "0f0e0d0c0b0a09080706050403020100");
    assert_eq!(license.licensee, "Example-Ltd");
    assert_eq!(
        (license.issued, license.expires),
        (At(1_767_225_600), At(1_769_817_599))
    );
    assert_eq!(license.grace_days, 0);
    assert_eq!(license.terms, Some(Terms::Evaluation));
    assert_eq!(license.cluster, Some(bound()));
    assert!(license.features.is_empty());
    assert_eq!(
        Keys::DEBUG.licensed(Some(EXPIRED_BOUND), Some(&bound()), At(1_769_817_599)),
        Licensed::ExpiringSoon(license.clone())
    );
    assert_eq!(
        Keys::DEBUG.licensed(Some(EXPIRED_BOUND), Some(&bound()), At(1_769_817_600)),
        Licensed::Expired(license)
    );
    let elsewhere: ClusterId = "0123456789abcdef0123456789abcdef".parse().expect("an id");
    for cluster in [Some(&elsewhere), None] {
        assert_eq!(
            Keys::DEBUG.read(EXPIRED_BOUND, cluster),
            Err(Rejection::OtherCluster)
        );
    }
}
