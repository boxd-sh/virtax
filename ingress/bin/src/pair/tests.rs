use super::{names, unshowable};
use crate::state::{Certificate, CertificateId};

fn pair(names: &[&str]) -> (String, String) {
    let made = rcgen::generate_simple_self_signed(
        names
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    (made.cert.pem(), made.signing_key.serialize_pem())
}

/// A certificate and the key that goes with it are a pair that can be
/// taken, whatever names it is for.
#[test]
fn a_certificate_and_its_key_can_be_taken() {
    let (chain, key) = pair(&["a.test", "*.app.test"]);
    assert_eq!(unshowable(&chain, &key), None);
}

/// What cannot be taken says why: no certificate, no key, a key of another
/// certificate.
#[test]
fn a_pair_that_cannot_be_taken_says_why() {
    let (chain, key) = pair(&["a.test"]);
    let (_, other_key) = pair(&["a.test"]);
    for (chain, key, said) in [
        ("NOT_A_CERT".to_owned(), key.clone(), "no PEM certificate"),
        (chain.clone(), "NOT_A_KEY".to_owned(), "no PEM private key"),
        (chain, other_key, "does not go with"),
    ] {
        let why = unshowable(&chain, &key).unwrap_or_default();
        assert!(why.contains(said), "{said}: {why}");
    }
}

/// The names a pair is for are its certificate's DNS names alone: a
/// subject's common name is none, as clients do not take it.
#[test]
fn a_pairs_names_are_its_dns_names_alone() {
    let (chain, _) = pair(&["A.test", "*.app.test"]);
    assert_eq!(names(&chain), ["a.test", "*.app.test"]);
    let mut params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "cn.test");
    let key = rcgen::KeyPair::generate().unwrap();
    let common = params.self_signed(&key).unwrap().pem();
    assert!(names(&common).is_empty(), "{:?}", names(&common));
}

/// A pair covers a host by one of its names, or one level under a `*.`
/// one; one made elsewhere with no name covers none; one the cluster issued
/// covers every host it is on.
#[test]
fn a_pair_covers_a_host_as_tls_matches_it() {
    let certificate = |names: Option<&[&str]>| Certificate {
        id: CertificateId::from("c1"),
        hostnames: Vec::new(),
        chain: String::new(),
        key: String::new(),
        names: names.map(|names| names.iter().map(|name| (*name).to_owned()).collect()),
        before: Vec::new(),
    };
    let made = certificate(Some(&["a.test", "*.app.test"]));
    assert!(made.covers("a.test"));
    assert!(made.covers("x.app.test"));
    assert!(made.covers("*.app.test"));
    assert!(!made.covers("b.test"));
    assert!(!made.covers("x.y.app.test"));
    assert!(
        !certificate(Some(&[])).covers("anything.test"),
        "made elsewhere with no name"
    );
    assert!(certificate(None).covers("anything.test"), "issued");
}
