use tonic::Code;
use virtax_cluster::proto::{Certificate, KeptCertificate, certificate::FromSecrets};
use virtax_cluster::state::State;

use super::*;

fn reference(name: &str) -> SecretRef {
    SecretRef {
        store: "sto_1".to_owned(),
        name: name.to_owned(),
    }
}

fn state() -> State {
    let mut state = State::from(virtax_cluster::proto::State::default());
    let Ok(_) = state.put::<virtax_cluster::state::Certificates>(KeptCertificate {
        certificate: Some(Certificate {
            id: "c1".to_owned(),
            source: Some(Source::Secrets(FromSecrets {
                certificate: Some(reference("cert")),
                key: Some(reference("key")),
            })),
            ..Default::default()
        }),
        ..Default::default()
    });
    state
}

/// A secret a certificate made elsewhere names takes only what can be half
/// of a pair: a PEM certificate for its certificate's, a PEM private key for
/// its key's; anything else is refused, NotACertificate, naming the two. A
/// secret no certificate names takes anything.
#[test]
fn a_certificates_secret_takes_only_what_can_be_its_half_of_a_pair() {
    let state = state();
    let made = rcgen::generate_simple_self_signed(vec!["a.test".to_owned()]).unwrap();
    let (chain, key) = (made.cert.pem(), made.signing_key.serialize_pem());
    for (name, value) in [
        ("cert", "NOT_A_CERT"),
        ("key", "NOT_A_KEY"),
        ("cert", key.as_str()),
        ("key", chain.as_str()),
    ] {
        let refused = certificates_take(&state, "sto_1", name, value.as_bytes())
            .expect_err(&format!("{name} = {value:.12}"));
        assert_eq!(refused.code(), Code::InvalidArgument, "{refused:?}");
        let said = crate::failure::detail_of::<NotACertificate>(&refused).expect("its detail");
        assert_eq!(said.certificate, Some(reference("cert")));
        assert_eq!(said.key, Some(reference("key")));
    }
    for (name, value) in [
        ("cert", chain.as_str()),
        ("key", key.as_str()),
        ("other", "anything"),
    ] {
        assert!(
            certificates_take(&state, "sto_1", name, value.as_bytes()).is_ok(),
            "{name}"
        );
    }
    assert!(
        certificates_take(&state, "sto_2", "cert", b"anything").is_ok(),
        "another store"
    );
}

/// Of two certificates that name the same secret with keys of their own,
/// the refusal names the pair of the one taken first, whatever their names.
#[test]
fn a_refusal_names_the_pair_of_the_certificate_taken_first() {
    use virtax_cluster::state::Certificates;
    let mut state = State::from(virtax_cluster::proto::State::default());
    for (id, key) in [("c2", "key2"), ("c1", "key1")] {
        let Ok(_) = state.put::<Certificates>(KeptCertificate {
            certificate: Some(Certificate {
                id: id.to_owned(),
                source: Some(Source::Secrets(FromSecrets {
                    certificate: Some(reference("cert")),
                    key: Some(reference(key)),
                })),
                ..Default::default()
            }),
            ..Default::default()
        });
    }
    let refused = certificates_take(&state, "sto_1", "cert", b"NOT_A_CERT").expect_err("refused");
    let said = crate::failure::detail_of::<NotACertificate>(&refused).expect("its detail");
    assert_eq!(said.key, Some(reference("key2")), "c2's, taken first");
}
