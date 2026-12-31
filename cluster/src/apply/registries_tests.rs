use super::*;
use prost::Message;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

fn run(state: &mut State, change: Change) -> Outcome {
    apply(
        state,
        proto::Change {
            change: Some(change),
        },
    )
}

fn done<M: Message + Default>(outcome: Outcome) -> M {
    match outcome {
        Outcome::Done(answer) => answer.decode().unwrap(),
        Outcome::Refused(refusal) => panic!("refused: {refusal:?}"),
    }
}

fn refused(outcome: Outcome) -> String {
    match outcome {
        Outcome::Refused(refusal) => refusal.detail_type,
        Outcome::Done(answer) => panic!("done: {answer:?}"),
    }
}

fn store(state: &mut State) -> model::SecretRef {
    done::<model::SecretStore>(run(
        state,
        Change::CreateStore(proto::CreateStore {
            id: String::from("sto_1"),
            sealed: [(String::from("pat"), vec![7, 7])].into(),
            ..Default::default()
        }),
    ));
    model::SecretRef {
        store: String::from("sto_1"),
        name: String::from("pat"),
    }
}

fn create(id: &str, registry: &str, secret: Option<model::SecretRef>) -> Change {
    Change::CreateCredential(proto::CreateCredential {
        sealed: if secret.is_some() {
            Vec::new()
        } else {
            vec![1, 2, 3]
        },
        credential: Some(model::RegistryCredential {
            id: String::from(id),
            registry: String::from(registry),
            username: String::from("laur"),
            secret,
            name: String::from("work"),
            ..Default::default()
        }),
    })
}

fn from_image(id: &str, image: &str, credential: &str) -> Change {
    Change::DiskFromImage(proto::DiskFromImage {
        id: String::from(id),
        image: String::from(image),
        credential: String::from(credential),
        live: format!("{id}-live"),
        ..Default::default()
    })
}

#[test]
fn a_credential_is_made_read_changed_and_removed_and_never_shows_its_password() {
    let mut state = State::default();
    let made: model::RegistryCredential = done(run(&mut state, create("crd_1", "GHCR.io", None)));
    assert_eq!(made.registry, "ghcr.io");
    assert_eq!(made.name, "work");
    assert_eq!(made.secret, None);
    let shown = made.encode_to_vec();
    assert!(
        !shown.windows(3).any(|bytes| bytes == [1, 2, 3]),
        "the password is not in the answer"
    );
    let changed: model::RegistryCredential = done(run(
        &mut state,
        Change::UpdateCredential(proto::UpdateCredential {
            credential: String::from("crd_1"),
            username: Some(String::from("bot")),
            password: Some(proto::update_credential::Password::Sealed(vec![9, 9])),
            ..Default::default()
        }),
    ));
    assert_eq!(
        (changed.username.as_str(), changed.registry.as_str()),
        ("bot", "ghcr.io")
    );
    assert!(
        state
            .table::<Credentials>()
            .get(&String::from("crd_1"))
            .is_some_and(|kept| kept.sealed == [9, 9]),
        "the sealed password is the one given last"
    );
    let kept: model::RegistryCredential = done(run(
        &mut state,
        Change::UpdateCredential(proto::UpdateCredential {
            credential: String::from("crd_1"),
            ..Default::default()
        }),
    ));
    assert_eq!(kept.username, "bot", "what is not given stays");
    assert!(
        state
            .table::<Credentials>()
            .get(&String::from("crd_1"))
            .is_some_and(|kept| kept.sealed == [9, 9]),
        "the sealed password is the one given last"
    );
    done::<proto::Removed>(run(
        &mut state,
        Change::RemoveCredential(proto::RemoveCredential {
            credential: String::from("crd_1"),
        }),
    ));
    assert_eq!(
        refused(run(
            &mut state,
            Change::RemoveCredential(proto::RemoveCredential {
                credential: String::from("crd_1"),
            }),
        )),
        "virtax.machine.NoSuchCredential"
    );
}

#[test]
fn a_credential_signs_in_only_to_its_own_registry() {
    let mut state = State::default();
    done::<model::RegistryCredential>(run(&mut state, create("crd_gh", "ghcr.io", None)));
    done::<model::RegistryCredential>(run(&mut state, create("crd_hub", "index.docker.io", None)));
    assert_eq!(
        refused(run(
            &mut state,
            from_image("dsk_1", "library/alpine:3.21", "crd_gh")
        )),
        "virtax.machine.OtherRegistry"
    );
    assert_eq!(
        refused(run(&mut state, from_image("dsk_1", "alpine", "crd_none"))),
        "virtax.machine.NoSuchCredential"
    );
    done::<model::Disk>(run(
        &mut state,
        from_image("dsk_2", "ghcr.io/boxd-sh/pgx:17", "crd_gh"),
    ));
    done::<model::Disk>(run(&mut state, from_image("dsk_3", "alpine", "crd_hub")));
    done::<model::Disk>(run(
        &mut state,
        from_image("dsk_4", "docker.io/library/alpine", "crd_hub"),
    ));
    let making = state
        .table::<crate::state::Makings>()
        .get(&String::from("dsk_2"))
        .unwrap();
    let credentials = making.credentials.as_ref().unwrap();
    assert_eq!(credentials.username, "laur");
    assert_eq!(
        credentials.password,
        Some(proto::image_credentials::Password::Sealed(vec![1, 2, 3])),
        "the fetch signs in as with a user name and password given inline"
    );
}

#[test]
fn an_image_s_registry_is_read_from_its_name() {
    use super::registries::registry_of;
    assert_eq!(registry_of("alpine"), "docker.io");
    assert_eq!(registry_of("library/alpine:3.21"), "docker.io");
    assert_eq!(registry_of("docker.io/library/alpine"), "docker.io");
    assert_eq!(registry_of("index.docker.io/library/alpine"), "docker.io");
    assert_eq!(
        registry_of("registry-1.docker.io/library/alpine"),
        "docker.io"
    );
    assert_eq!(registry_of("ghcr.io/boxd-sh/pgx:17"), "ghcr.io");
    assert_eq!(
        registry_of("10.0.63.10:5000/virtax-try/guest-service:1"),
        "10.0.63.10:5000"
    );
    assert_eq!(registry_of("localhost/thing"), "localhost");
    assert_eq!(
        registry_of("Registry.Example.com:5000/a/b"),
        "registry.example.com:5000"
    );
}

#[test]
fn the_secret_a_credential_reads_its_password_from_is_not_removed() {
    let mut state = State::default();
    let secret = store(&mut state);
    let made: model::RegistryCredential = done(run(
        &mut state,
        create("crd_1", "ghcr.io", Some(secret.clone())),
    ));
    assert_eq!(made.secret.as_ref(), Some(&secret));
    assert_eq!(
        refused(run(
            &mut state,
            Change::RemoveSecret(proto::RemoveSecret {
                secret: Some(secret.clone()),
            }),
        )),
        "virtax.machine.SecretInUse"
    );
    done::<model::Disk>(run(&mut state, from_image("dsk_1", "ghcr.io/a/b", "crd_1")));
    assert_eq!(
        state
            .table::<crate::state::Makings>()
            .in_order()
            .next()
            .unwrap()
            .credentials
            .as_ref()
            .unwrap()
            .password,
        Some(proto::image_credentials::Password::Secret(secret.clone())),
        "read from the secret when the image is fetched"
    );
    let missing = model::SecretRef {
        store: String::from("sto_1"),
        name: String::from("nope"),
    };
    assert_eq!(
        refused(run(&mut state, create("crd_2", "ghcr.io", Some(missing)))),
        "virtax.machine.NoSuchSecret"
    );
}
