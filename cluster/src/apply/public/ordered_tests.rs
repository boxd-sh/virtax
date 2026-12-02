use super::*;

fn state() -> proto::State {
    proto::State {
        certificates: vec![proto::KeptCertificate {
            certificate: Some(proto::Certificate {
                id: String::from("own-app"),
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn ordered(url: &str, key: &[u8]) -> proto::CertificateOrdered {
    proto::CertificateOrdered {
        certificate: String::from("own-app"),
        url: String::from(url),
        key: key.to_vec(),
        at: 1_700_000_000,
    }
}

/// The order made for a certificate is kept with it in the agreed state,
/// with its key once it is made, until the authority answers it: an issued
/// certificate and an order forgotten clear it, a failure keeps it.
#[test]
fn an_order_is_kept_with_its_certificate_until_it_is_answered() {
    let mut state = state();
    certificate_ordered(&mut state, ordered("https://acme/order/1", b"")).unwrap();
    certificate_ordered(&mut state, ordered("https://acme/order/1", b"sealed")).unwrap();
    assert_eq!(
        state.certificates[0].ordered,
        Some(proto::Ordered {
            url: String::from("https://acme/order/1"),
            key: b"sealed".to_vec(),
            at: 1_700_000_000,
        })
    );
    certificate_failed(
        &mut state,
        proto::CertificateFailed {
            certificate: String::from("own-app"),
            why: String::from("not within half an hour"),
        },
    )
    .unwrap();
    assert!(
        state.certificates[0].ordered.is_some(),
        "a failure keeps it"
    );
    certificate_issued(
        &mut state,
        proto::CertificateIssued {
            certificate: String::from("own-app"),
            chain: String::from("chain"),
            key: b"key".to_vec(),
            expires: None,
        },
    )
    .unwrap();
    assert!(state.certificates[0].ordered.is_none(), "issued clears it");
    certificate_ordered(&mut state, ordered("https://acme/order/2", b"")).unwrap();
    certificate_ordered(&mut state, ordered("", b"")).unwrap();
    assert!(state.certificates[0].ordered.is_none(), "forgotten");
    assert!(certificate_ordered(&mut proto::State::default(), ordered("u", b"")).is_err());
}
