//! What the fifth rules change for hosts, zones, certificates, stores, keys
//! and credentials: each against the same change below them.

use super::super::{Outcome, apply_to};
use super::*;
use crate::rules::fifth::raised;
use crate::state::State;
use proto::change::Change;

fn apply(state: &mut State, change: Change) -> Outcome {
    apply_to(
        state,
        proto::Change {
            change: Some(change),
        },
    )
}

fn done(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Done(_))
}

fn at(fifth: bool) -> State {
    let mut state = State::from(proto::State::default());
    if fifth {
        raised(&mut state);
    }
    state
}

fn key(id: &str, hash: &[u8]) -> Change {
    Change::CreateKey(proto::CreateKey {
        id: String::from(id),
        of: String::from("p-1"),
        hash: hash.to_vec(),
        ..Default::default()
    })
}

/// From the fifth rules a key whose hash another key has is refused at its
/// change.
#[test]
fn a_key_whose_hash_another_has_is_refused_from_the_fifth_rules() {
    let mut state = at(true);
    assert!(done(&apply(&mut state, key("k-1", &[7]))));
    let second = apply(&mut state, key("k-2", &[7]));
    assert!(!done(&second));
    assert!(done(&apply(&mut state, key("k-3", &[8]))));
}

fn store(state: &mut State, sealed: &[(&str, &[u8])]) {
    assert!(done(&apply(
        state,
        Change::CreateStore(proto::CreateStore {
            id: String::from("s-1"),
            sealed: sealed
                .iter()
                .map(|(name, value)| (String::from(*name), value.to_vec()))
                .collect(),
            ..Default::default()
        }),
    )));
}

fn secret(name: &str) -> model::SecretRef {
    model::SecretRef {
        store: String::from("s-1"),
        name: String::from(name),
    }
}

fn given(id: &str, certificate_read: &[u8], key_read: &[u8]) -> Change {
    Change::GivenCertificate(proto::GivenCertificate {
        id: String::from(id),
        certificate: Some(secret("tls")),
        key: Some(secret("key")),
        hostnames: vec![String::from("a.example.test")],
        certificate_read: certificate_read.to_vec(),
        key_read: key_read.to_vec(),
        ..Default::default()
    })
}

/// From the fifth rules a certificate made elsewhere is judged against its
/// secrets as they are at the change: read from other values, it is
/// refused; read from these, or left out, it is taken.
#[test]
fn a_certificate_made_elsewhere_is_judged_against_its_secrets_at_the_change() {
    let mut state = at(true);
    store(
        &mut state,
        &[("tls", b"sealed-chain"), ("key", b"sealed-key")],
    );
    let stale = apply(&mut state, given("c-1", b"older-chain", b"sealed-key"));
    assert!(!done(&stale), "read from other values");
    assert!(done(&apply(
        &mut state,
        given("c-2", b"sealed-chain", b"sealed-key")
    )));
    assert!(done(&apply(&mut state, given("c-3", b"", b""))));
}

fn ordered(url: &str, key: &[u8]) -> Change {
    Change::CertificateOrdered(proto::CertificateOrdered {
        certificate: String::from("c-1"),
        url: String::from(url),
        key: key.to_vec(),
        at: 1,
    })
}

/// From the fifth rules an order told again keeps the key already kept for
/// it; a new order takes its own.
#[test]
fn an_ordered_certificate_keeps_the_key_kept_for_the_same_order() {
    {
        let mut state = at(true);
        let Ok(_) = state.put::<Certificates>(proto::KeptCertificate {
            certificate: Some(proto::Certificate {
                id: String::from("c-1"),
                ..Default::default()
            }),
            ..Default::default()
        });
        let key_of = |state: &State| {
            state
                .table::<Certificates>()
                .get(&String::from("c-1"))
                .and_then(|kept| kept.ordered.as_ref())
                .map(|ordered| ordered.key.clone())
        };
        assert!(done(&apply(&mut state, ordered("o-1", b"first"))));
        assert!(done(&apply(&mut state, ordered("o-1", b"second"))));
        assert_eq!(key_of(&state), Some(b"first".to_vec()));
        assert!(done(&apply(&mut state, ordered("o-2", b"third"))));
        assert_eq!(key_of(&state), Some(b"third".to_vec()));
    }
}

/// From the fifth rules a secret that a disk still being made names is in
/// use and cannot be removed.
#[test]
fn a_secret_a_disk_being_made_names_is_in_use_from_the_fifth_rules() {
    {
        let mut state = at(true);
        store(&mut state, &[("password", b"sealed")]);
        let Ok(_) = state.put::<crate::state::Makings>(proto::Making {
            disk: String::from("d-1"),
            from: Some(proto::making::From::Image(String::from("example.test/app"))),
            credentials: Some(proto::ImageCredentials {
                username: String::from("me"),
                password: Some(proto::image_credentials::Password::Secret(secret(
                    "password",
                ))),
            }),
            ..Default::default()
        });
        let removed = apply(
            &mut state,
            Change::RemoveSecret(proto::RemoveSecret {
                secret: Some(secret("password")),
            }),
        );
        assert!(!done(&removed));
    }
}

/// From the fifth rules a change settles only the hosts it could have
/// moved, and leaves every host as a settle of every host would: after each
/// change of a long run of certificates, zones and hosts, a full settle
/// changes nothing.
#[test]
fn from_the_fifth_rules_a_settle_of_what_was_touched_leaves_every_host_settled() {
    let mut state = at(true);
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut roll = |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    for step in 0..400 {
        let zone = format!("z-{}", roll(3));
        let host = format!("h-{}", roll(6));
        let certificate = format!("c-{}", roll(3));
        let change = match roll(7) {
            0 => Change::CreateZone(proto::CreateZone {
                id: zone.clone(),
                domain: format!("{zone}.test"),
                ..Default::default()
            }),
            1 => Change::ZoneDelegated(proto::ZoneDelegated {
                zone,
                delegated: roll(2) == 0,
            }),
            2 => Change::RemoveZone(proto::RemoveZone { zone }),
            3 => Change::CreateHost(proto::CreateHost {
                id: host.clone(),
                hostname: format!("{host}.z-{}.test", roll(3)),
                mode: if roll(2) == 0 {
                    proto::Mode::Pass as i32
                } else {
                    proto::Mode::Http as i32
                },
                ..Default::default()
            }),
            4 => Change::RemoveHost(proto::RemoveHost { host }),
            5 => Change::HostResolved(proto::HostResolved {
                host,
                resolves: roll(2) == 0,
            }),
            _ => Change::CertificateFailed(proto::CertificateFailed {
                certificate,
                why: String::from("no"),
            }),
        };
        let _ = apply(&mut state, change);
        let before = state.encode();
        settle_all_hosts(&mut state);
        assert!(state.encode() == before, "step {step}: every host settled");
    }
}

/// From the fifth rules a host taken out and made again stands last in the
/// order the hosts were taken in, whatever its key.
#[test]
fn a_host_made_again_stands_last_in_the_order_taken_from_the_fifth_rules() {
    let mut state = at(true);
    for id in ["h-1", "h-2", "h-3"] {
        state
            .put::<Hosts>(proto::Host {
                id: String::from(id),
                hostname: format!("{id}.test"),
                ..Default::default()
            })
            .expect("a fresh hostname");
    }
    state.delete::<Hosts>(&String::from("h-1"));
    state
        .put::<Hosts>(proto::Host {
            id: String::from("h-1"),
            hostname: String::from("h-1.test"),
            ..Default::default()
        })
        .expect("a fresh hostname");
    let order: Vec<&str> = state
        .taken_order::<Hosts>()
        .map(|host| host.id.as_str())
        .collect();
    assert_eq!(order, ["h-2", "h-3", "h-1"]);
}

/// The raise settles every host: a host left unsettled before it (ready
/// though its certificate is not issued, or not ready though it passes
/// through) stands settled right after it, and stays so when the change
/// after the raise, which settles only what it touched, does not touch it.
#[test]
fn the_raise_settles_a_host_left_unsettled_before_it() {
    let mut state = at(false);
    state
        .put::<Hosts>(proto::Host {
            id: String::from("h-pass"),
            hostname: String::from("pass.example.test"),
            mode: proto::Mode::Pass as i32,
            resolves: true,
            ready: false,
            ..Default::default()
        })
        .expect("a fresh hostname");
    state
        .put::<Hosts>(proto::Host {
            id: String::from("h-shown"),
            hostname: String::from("shown.example.test"),
            mode: proto::Mode::Http as i32,
            certificate: Some(String::from("c-none")),
            resolves: true,
            ready: true,
            ..Default::default()
        })
        .expect("a fresh hostname");
    let ready = |state: &State, id: &str| {
        state
            .table::<Hosts>()
            .get(&String::from(id))
            .map(|host| host.ready)
    };
    raised(&mut state);
    assert!(crate::rules::fifth(&state));
    assert_eq!(ready(&state, "h-pass"), Some(true), "settled at the raise");
    assert_eq!(
        ready(&state, "h-shown"),
        Some(false),
        "settled at the raise"
    );
    assert!(done(&apply(&mut state, key("k-1", &[1]))));
    assert_eq!(ready(&state, "h-pass"), Some(true), "and after a change");
    assert_eq!(ready(&state, "h-shown"), Some(false), "and after a change");
}
