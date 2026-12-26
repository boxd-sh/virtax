use super::*;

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

/// A pair is found whole only when its key goes with its certificate and
/// its names cover every host of the certificate; otherwise why says what
/// its secrets hold.
#[test]
fn a_pair_is_found_whole_only_when_it_goes_together_and_covers_every_host() {
    let (chain, key) = pair(&["*.app.example.com", "api.example.com"]);
    assert_eq!(
        verdict(
            &hosts(&["a.app.example.com", "api.example.com"]),
            chain.clone(),
            &key
        ),
        Verdict::Chain(chain.clone())
    );
    assert_eq!(
        verdict(
            &hosts(&["api.example.com", "www.example.com"]),
            chain.clone(),
            &key
        ),
        Verdict::Why("its certificate does not cover www.example.com".to_owned())
    );
    let (_, other) = pair(&["api.example.com"]);
    assert_eq!(
        verdict(&hosts(&["api.example.com"]), chain, &other),
        Verdict::Why("its key does not go with its certificate".to_owned())
    );
}
