//! A point refers to the secrets and the stores its machine named when the
//! point was taken, as a machine does: a secret or a store a point names is
//! not removed while that point is kept, refused as for one a machine names;
//! and a machine made from a point is refused when a secret or a store it
//! would name is gone. Control asks these before it proposes.

use super::*;
use prost::Message;

fn change(change: Change) -> proto::Change {
    proto::Change {
        change: Some(change),
    }
}

fn done<M: Message + Default>(outcome: Outcome) -> M {
    match outcome {
        Outcome::Done(answer) => answer.decode().unwrap(),
        Outcome::Refused(refusal) => panic!("refused: {refusal:?}"),
    }
}

fn token() -> model::SecretRef {
    model::SecretRef {
        store: String::from("s1"),
        name: String::from("token"),
    }
}

/// The store s1 holding `token`, and the point p1 of a machine that is
/// gone, kept with the environment `environment` its machine had.
fn kept_point(environment: model::Environment) -> State {
    let mut state = State::default();
    done::<model::SecretStore>(apply_to(
        &mut state,
        change(Change::CreateStore(proto::CreateStore {
            id: String::from("s1"),
            made: None,
            sealed: HashMap::from([(String::from("token"), vec![1, 2, 3])]),
            described: None,
        })),
    ));
    let Ok(_) = state.put::<Points>(model::Point {
        id: String::from("p1"),
        of: String::from("m1"),
        inside: Some(model::Inside {
            environment: Some(environment),
            ..Default::default()
        }),
        ready: true,
        ..Default::default()
    });
    state
}

fn in_env() -> model::Environment {
    model::Environment {
        env: HashMap::from([(
            String::from("TOKEN"),
            model::EnvValue {
                env_value: Some(model::env_value::EnvValue::Secret(token())),
            },
        )]),
        ..Default::default()
    }
}

fn in_a_file() -> model::Environment {
    model::Environment {
        files: vec![model::SecretFile {
            path: String::from("/run/secrets/token"),
            secret: Some(token()),
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn taken_from() -> model::Environment {
    model::Environment {
        env_from: vec![String::from("s1")],
        ..Default::default()
    }
}

#[test]
fn a_secret_a_point_names_is_not_removed_while_the_point_is_kept() {
    for (what, environment) in [("an env value", in_env()), ("a file", in_a_file())] {
        let state = kept_point(environment);
        assert_eq!(
            secret_removal_refused(&state, &token()),
            Some(
                model::SecretInUse {
                    secret: Some(token())
                }
                .into()
            ),
            "{what}"
        );
        assert_eq!(
            store_removal_refused(&state, "s1"),
            Some(
                model::StoreInUse {
                    store: String::from("s1")
                }
                .into()
            ),
            "{what}"
        );
        assert!(
            secrets_dropped_refused(&state, "s1", []).is_some(),
            "{what}: nor dropped by setting the store's secrets"
        );
        assert_eq!(secrets_dropped_refused(&state, "s1", ["token"]), None);
    }
}

#[test]
fn a_store_a_point_takes_its_environment_from_is_not_removed_while_the_point_is_kept() {
    let state = kept_point(taken_from());
    assert!(store_removal_refused(&state, "s1").is_some());
    assert_eq!(
        secret_removal_refused(&state, &token()),
        None,
        "a secret of it may still go"
    );
}

#[test]
fn once_the_point_is_removed_its_secrets_and_stores_can_be_removed() {
    let mut state = kept_point(in_env());
    done::<proto::Removed>(apply_to(
        &mut state,
        change(Change::RemovePoint(proto::RemovePoint {
            point: String::from("p1"),
        })),
    ));
    assert_eq!(secret_removal_refused(&state, &token()), None);
    assert_eq!(store_removal_refused(&state, "s1"), None);
}

#[test]
fn a_machine_is_not_made_from_a_point_whose_secret_or_store_is_gone() {
    for (what, environment, gone) in [
        ("an env value", in_env(), "virtax.machine.NoSuchSecret"),
        ("a file", in_a_file(), "virtax.machine.NoSuchSecret"),
        (
            "a store taken from",
            taken_from(),
            "virtax.machine.NoSuchStore",
        ),
    ] {
        let mut state = kept_point(environment);
        assert_eq!(point_secrets_refused(&state, "p1"), None, "{what}");
        match gone {
            "virtax.machine.NoSuchSecret" => {
                done::<model::SecretStore>(apply_to(
                    &mut state,
                    change(Change::RemoveSecret(proto::RemoveSecret {
                        secret: Some(token()),
                    })),
                ));
            }
            _ => {
                done::<proto::Removed>(apply_to(
                    &mut state,
                    change(Change::RemoveStore(proto::RemoveStore {
                        store: String::from("s1"),
                    })),
                ));
            }
        }
        assert_eq!(
            point_secrets_refused(&state, "p1").map(|refusal| refusal.detail_type),
            Some(String::from(gone)),
            "{what}: removed through the change, as a cluster before the rule let it"
        );
    }
}

#[test]
fn a_failed_point_keeps_no_secret_and_no_store() {
    for environment in [in_env(), in_a_file(), taken_from()] {
        let mut state = kept_point(environment);
        state.update::<Points, _>(&String::from("p1"), |point| {
            point.ready = false;
            point.failed = Some(String::from(
                "its machine stopped before the point's state was kept",
            ));
        });
        assert_eq!(secret_removal_refused(&state, &token()), None);
        assert_eq!(store_removal_refused(&state, "s1"), None);
    }
}
