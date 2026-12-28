use rcgen::{CertificateParams, DnType, KeyPair, SanType, date_time_ymd};

use super::read;

/// A certificate made of `params`, signed by its own key, and that key.
fn made(params: CertificateParams) -> (String, String) {
    let key = KeyPair::generate().unwrap();
    let certificate = params.self_signed(&key).unwrap();
    (certificate.pem(), key.serialize_pem())
}

fn for_names(names: &[&str]) -> CertificateParams {
    CertificateParams::new(
        names
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

#[test]
fn a_certificate_whose_time_has_passed_or_not_yet_come_is_not_taken() {
    let mut passed = for_names(&["app.example.com"]);
    passed.not_before = date_time_ymd(2020, 1, 1);
    passed.not_after = date_time_ymd(2021, 1, 1);
    let (certificate, key) = made(passed);
    assert_eq!(read(certificate.as_bytes(), key.as_bytes()), None, "passed");
    let mut coming = for_names(&["app.example.com"]);
    coming.not_before = date_time_ymd(2090, 1, 1);
    coming.not_after = date_time_ymd(2091, 1, 1);
    let (certificate, key) = made(coming);
    assert_eq!(
        read(certificate.as_bytes(), key.as_bytes()),
        None,
        "not yet come"
    );
    let (certificate, key) = made(for_names(&["app.example.com"]));
    assert!(
        read(certificate.as_bytes(), key.as_bytes()).is_some(),
        "valid now"
    );
}

#[test]
fn the_common_name_is_a_name_covered_only_when_the_certificate_has_no_alternative_names() {
    let mut by_address = for_names(&[]);
    by_address.subject_alt_names = vec![SanType::IpAddress("192.0.2.7".parse().unwrap())];
    by_address
        .distinguished_name
        .push(DnType::CommonName, "app.example.com");
    let (certificate, key) = made(by_address);
    assert_eq!(
        read(certificate.as_bytes(), key.as_bytes()),
        None,
        "a SAN of an address alone"
    );
    let mut no_alternatives = for_names(&[]);
    no_alternatives
        .distinguished_name
        .push(DnType::CommonName, "App.Example.com");
    let (certificate, key) = made(no_alternatives);
    assert_eq!(
        read(certificate.as_bytes(), key.as_bytes()).map(|read| read.hostnames),
        Some(vec![String::from("app.example.com")])
    );
}

#[test]
fn a_chain_is_taken_only_when_every_certificate_of_it_reads() {
    let (leaf, key) = made(for_names(&["app.example.com"]));
    let (other, _) = made(for_names(&["ca.example.com"]));
    let whole = format!("{leaf}{other}");
    assert!(
        read(whole.as_bytes(), key.as_bytes()).is_some(),
        "a chain that reads"
    );
    let broken = format!("{leaf}-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n");
    assert_eq!(
        read(broken.as_bytes(), key.as_bytes()),
        None,
        "a chain whose second does not read"
    );
}
