use std::collections::HashMap;

use virtax_cluster::proto::{Certificate, KeptCertificate, KeptCredential, Placed, certificate};
use virtax_machine::proto::{
    EnvValue, Environment, Inside, RegistryCredential, SecretFile, SecretRef, env_value,
};

use super::used_by;

fn secret(name: &str) -> SecretRef {
    SecretRef {
        store: String::from("sto_1"),
        name: String::from(name),
    }
}

fn machine(id: &str, environment: Environment) -> Placed {
    Placed {
        id: String::from(id),
        inside: Some(Inside {
            environment: Some(environment),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn given(id: &str, certificate: &str, key: &str) -> KeptCertificate {
    KeptCertificate {
        certificate: Some(Certificate {
            id: String::from(id),
            source: Some(certificate::Source::Secrets(certificate::FromSecrets {
                certificate: Some(secret(certificate)),
                key: Some(secret(key)),
            })),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn what_refers_to_a_secret_is_every_machine_certificate_and_credential_that_names_it() {
    let mut state = crate::machines_held::with(
        virtax_cluster::proto::State {
            ..Default::default()
        },
        vec![
            machine(
                "mch_env",
                Environment {
                    env: HashMap::from([(
                        String::from("TOKEN"),
                        EnvValue {
                            env_value: Some(env_value::EnvValue::Secret(secret("token"))),
                        },
                    )]),
                    ..Default::default()
                },
            ),
            machine(
                "mch_file",
                Environment {
                    files: vec![SecretFile {
                        secret: Some(secret("token")),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ),
            machine(
                "mch_other",
                Environment {
                    files: vec![SecretFile {
                        secret: Some(secret("other")),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ),
        ],
    );
    for kept in [
        given("crt_cert", "token", "key"),
        given("crt_key", "cert", "token"),
        given("crt_other", "cert", "key"),
    ] {
        let Ok(_) = state.put::<virtax_cluster::state::Certificates>(kept);
    }
    let Ok(_) = state.put::<virtax_cluster::state::Credentials>(KeptCredential {
        credential: Some(RegistryCredential {
            id: String::from("crd_1"),
            secret: Some(secret("token")),
            ..Default::default()
        }),
        ..Default::default()
    });
    assert_eq!(
        used_by(&state, &secret("token")),
        ["crd_1", "crt_cert", "crt_key", "mch_env", "mch_file"]
    );
    assert!(used_by(&state, &secret("nothing")).is_empty());
}

#[test]
fn a_point_that_names_a_secret_is_listed_and_holds_it_as_a_machine_does() {
    use virtax_machine::proto::{Point, SecretInUse, StoreInUse};
    let mut state = virtax_cluster::state::State::default();
    let Ok(_) = state.put::<virtax_cluster::state::Stores>(virtax_cluster::proto::KeptStore {
        store: Some(virtax_machine::proto::SecretStore {
            id: String::from("sto_1"),
            secrets: vec![String::from("token")],
            ..Default::default()
        }),
        ..Default::default()
    });
    let Ok(_) = state.put::<virtax_cluster::state::Points>(Point {
        id: String::from("pnt_1"),
        inside: Some(Inside {
            environment: Some(Environment {
                files: vec![SecretFile {
                    path: String::from("/run/secrets/token"),
                    secret: Some(secret("token")),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        }),
        ready: true,
        ..Default::default()
    });
    assert_eq!(used_by(&state, &secret("token")), [String::from("pnt_1")]);
    let refused = super::refused_here(virtax_cluster::apply::secret_removal_refused(
        &state,
        &secret("token"),
    ))
    .expect_err("refused");
    assert!(crate::failure::detail_of::<SecretInUse>(&refused).is_some());
    let refused = super::refused_here(virtax_cluster::apply::store_removal_refused(
        &state, "sto_1",
    ))
    .expect_err("refused");
    assert!(crate::failure::detail_of::<StoreInUse>(&refused).is_some());
}
