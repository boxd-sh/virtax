use std::collections::HashMap;

use virtax_cluster::proto::{
    Certificate, KeptCertificate, KeptCredential, Placed, State, certificate,
};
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
    let state = State {
        machines: vec![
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
        certificates: vec![
            given("crt_cert", "token", "key"),
            given("crt_key", "cert", "token"),
            given("crt_other", "cert", "key"),
        ],
        credentials: vec![KeptCredential {
            credential: Some(RegistryCredential {
                id: String::from("crd_1"),
                secret: Some(secret("token")),
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(
        used_by(&state, &secret("token")),
        ["crd_1", "crt_cert", "crt_key", "mch_env", "mch_file"]
    );
    assert!(used_by(&state, &secret("nothing")).is_empty());
}
