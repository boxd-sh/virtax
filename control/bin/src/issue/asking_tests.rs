use super::*;

fn kept(id: &str, state: certificate::State, from_issuer: bool) -> KeptCertificate {
    KeptCertificate {
        certificate: Some(Certificate {
            id: String::from(id),
            source: Some(if from_issuer {
                certificate::Source::Issuer(certificate::FromIssuer {
                    issuer: String::from("acme"),
                })
            } else {
                certificate::Source::Secrets(certificate::FromSecrets::default())
            }),
            state: state as i32,
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn only_a_certificate_from_an_issuer_that_is_pending_renewing_or_failed_is_wanted() {
    let now = SystemTime::now();
    assert!(wanted(
        &kept("crt_a", certificate::State::Pending, true),
        now
    ));
    assert!(wanted(
        &kept("crt_b", certificate::State::Failed, true),
        now
    ));
    assert!(wanted(
        &KeptCertificate {
            renewing: true,
            ..kept("crt_c", certificate::State::Issued, true)
        },
        now
    ));
    assert!(!wanted(
        &kept("crt_d", certificate::State::Issued, true),
        now
    ));
    assert!(!wanted(
        &kept("crt_e", certificate::State::Pending, false),
        now
    ));
}

#[test]
fn a_certificate_removed_or_no_longer_asked_for_is_forgotten_and_one_busy_is_left_busy() {
    let mut asking = Asking::default();
    for id in ["crt_wanted", "crt_issued", "crt_removed"] {
        asking.renewed.insert(String::from(id), Instant::now());
        asking.grounds.insert(String::from(id), vec![true]);
    }
    asking.busy.insert(String::from("crt_removed"));
    let now = SystemTime::now();
    let certificates = [
        kept("crt_wanted", certificate::State::Failed, true),
        kept("crt_issued", certificate::State::Issued, true),
    ];
    asking.forget_all_but(&still_wanted(certificates.iter(), now));
    let mut renewed: Vec<&String> = asking.renewed.keys().collect();
    renewed.sort();
    let mut grounds: Vec<&String> = asking.grounds.keys().collect();
    grounds.sort();
    assert_eq!(renewed, ["crt_wanted"]);
    assert_eq!(grounds, ["crt_wanted"]);
    assert!(
        asking.busy.contains("crt_removed"),
        "an asking under way ends by itself"
    );
}
