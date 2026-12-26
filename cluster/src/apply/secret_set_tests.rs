use super::*;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

fn change(change: Change) -> proto::Change {
    proto::Change {
        change: Some(change),
    }
}

fn at(seconds: i64) -> Option<prost_types::Timestamp> {
    Some(prost_types::Timestamp { seconds, nanos: 0 })
}

fn secret(name: &str) -> model::SecretRef {
    model::SecretRef {
        store: String::from("sto_1"),
        name: String::from(name),
    }
}

fn done(outcome: Outcome) {
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
}

fn refused(outcome: Outcome) -> String {
    match outcome {
        Outcome::Refused(refusal) => refusal.detail_type,
        Outcome::Done(answer) => panic!("done: {answer:?}"),
    }
}

fn store(state: &mut State, names: &[&str], made: i64) {
    done(apply(
        state,
        change(Change::CreateStore(proto::CreateStore {
            id: String::from("sto_1"),
            made: at(made),
            sealed: names
                .iter()
                .map(|name| (String::from(*name), vec![1, 2, 3]))
                .collect(),
            described: None,
        })),
    ));
}

fn set_times(state: &State) -> Vec<(String, i64)> {
    let mut times: Vec<(String, i64)> = state
        .table::<Stores>()
        .get(&String::from("sto_1"))
        .expect("the store")
        .set
        .iter()
        .map(|(name, when)| (name.clone(), when.seconds))
        .collect();
    times.sort();
    times
}

#[test]
fn a_secret_says_when_its_value_was_last_set() {
    let mut state = State::default();
    store(&mut state, &["a", "b"], 100);
    assert_eq!(
        set_times(&state),
        [(String::from("a"), 100), (String::from("b"), 100)]
    );
    done(apply(
        &mut state,
        change(Change::SetSecret(proto::SetSecret {
            secret: Some(secret("b")),
            sealed: vec![4],
            made: at(200),
            judged: Vec::new(),
        })),
    ));
    assert_eq!(
        set_times(&state),
        [(String::from("a"), 100), (String::from("b"), 200)]
    );
    done(apply(
        &mut state,
        change(Change::SetAllSecrets(proto::SetAllSecrets {
            store: String::from("sto_1"),
            sealed: [(String::from("a"), vec![5])].into_iter().collect(),
            made: at(300),
            judged: Vec::new(),
        })),
    ));
    assert_eq!(set_times(&state), [(String::from("a"), 300)]);
    done(apply(
        &mut state,
        change(Change::RemoveSecret(proto::RemoveSecret {
            secret: Some(secret("a")),
        })),
    ));
    assert!(set_times(&state).is_empty());
}

#[test]
fn a_secret_a_certificate_names_cannot_be_removed() {
    for (certificate, key) in [("cert", "other"), ("other", "cert")] {
        let mut state = State::default();
        store(&mut state, &["cert", "other"], 100);
        done(apply(
            &mut state,
            change(Change::GivenCertificate(proto::GivenCertificate {
                id: String::from("crt_1"),
                certificate: Some(secret(certificate)),
                key: Some(secret(key)),
                hostnames: vec![String::from("app.example.com")],
                ..Default::default()
            })),
        ));
        assert_eq!(
            refused(apply(
                &mut state,
                change(Change::RemoveSecret(proto::RemoveSecret {
                    secret: Some(secret("cert")),
                })),
            )),
            "virtax.machine.SecretInUse",
            "named as {}",
            if certificate == "cert" {
                "its certificate"
            } else {
                "its key"
            }
        );
        assert_eq!(
            refused(apply(
                &mut state,
                change(Change::SetAllSecrets(proto::SetAllSecrets {
                    store: String::from("sto_1"),
                    sealed: [(String::from("other"), vec![5])].into_iter().collect(),
                    made: at(300),
                    judged: Vec::new(),
                })),
            )),
            "virtax.machine.SecretInUse"
        );
    }
}
