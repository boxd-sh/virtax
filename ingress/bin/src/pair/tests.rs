use super::unshowable;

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

fn hosts(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

/// A certificate and the key that goes with it, covering every host it is
/// on, by a name or one level under a `*.` one, can be shown.
#[test]
fn a_whole_pair_that_covers_its_hosts_can_be_shown() {
    let (chain, key) = pair(&["a.test", "*.app.test"]);
    assert_eq!(
        unshowable(&chain, &key, &hosts(&["a.test", "x.app.test"])),
        None
    );
    assert_eq!(unshowable(&chain, &key, &[]), None, "on no host yet");
}

/// What cannot be shown says why: no certificate, no key, a key of another
/// certificate, a host it does not cover (a `*.` name covers one level
/// only).
#[test]
fn a_pair_that_cannot_be_shown_says_why() {
    let (chain, key) = pair(&["a.test", "*.app.test"]);
    let (_, other_key) = pair(&["a.test"]);
    let cases = [
        (
            "NOT_A_CERT".to_owned(),
            key.clone(),
            &["a.test"][..],
            "no PEM certificate",
        ),
        (
            chain.clone(),
            "NOT_A_KEY".to_owned(),
            &["a.test"][..],
            "no PEM private key",
        ),
        (
            chain.clone(),
            other_key,
            &["a.test"][..],
            "does not go with",
        ),
        (
            chain.clone(),
            key.clone(),
            &["b.test"][..],
            "does not cover b.test",
        ),
        (
            chain.clone(),
            key.clone(),
            &["x.y.app.test"][..],
            "does not cover x.y.app.test",
        ),
    ];
    for (chain, key, on, said) in cases {
        let why = unshowable(&chain, &key, &hosts(on)).unwrap_or_default();
        assert!(why.contains(said), "{said}: {why}");
    }
}
