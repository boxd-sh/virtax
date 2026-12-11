use super::{
    Answer, Applied, Refusal, State, described, fresh_id, given, malformed, model, proto, removed,
    secret_exists, update, within_limits,
};

const HUB: &str = "docker.io";

pub fn registry(name: &str) -> String {
    let name = name.trim().trim_end_matches('/').to_lowercase();
    match name.as_str() {
        "index.docker.io" | "registry-1.docker.io" | "registry.hub.docker.com" => String::from(HUB),
        _ => name,
    }
}

pub fn registry_of(image: &str) -> String {
    match image.split_once('/') {
        Some((first, _)) if first.contains('.') || first.contains(':') || first == "localhost" => {
            registry(first)
        }
        _ => String::from(HUB),
    }
}

fn at(state: &proto::State, id: &str) -> Result<usize, Refusal> {
    state
        .credentials
        .iter()
        .position(|kept| {
            kept.credential
                .as_ref()
                .is_some_and(|credential| credential.id == id)
        })
        .ok_or_else(|| {
            model::NoSuchCredential {
                credential: String::from(id),
            }
            .into()
        })
}

fn credential_mut(kept: &mut proto::KeptCredential) -> &mut model::RegistryCredential {
    kept.credential.get_or_insert_with(Default::default)
}

pub fn create(state: &mut State, change: proto::CreateCredential) -> Applied {
    let mut credential = change
        .credential
        .ok_or_else(|| malformed("the credential"))?;
    fresh_id(state, &credential.id)?;
    credential.registry = registry(&credential.registry);
    given(&credential.registry, "the registry")?;
    given(&credential.username, "the user name")?;
    match &credential.secret {
        Some(secret) => secret_exists(state, secret)?,
        None if change.sealed.is_empty() => return Err(malformed("the password")),
        None => {}
    }
    let by = model::Described {
        name: Some(std::mem::take(&mut credential.name)),
        labels: Some(model::Labels {
            labels: std::mem::take(&mut credential.labels),
        }),
        tags: Some(model::Tags {
            tags: std::mem::take(&mut credential.tags),
        }),
    };
    within_limits(&by)?;
    described(&mut credential, by);
    let answer = Answer::of(&credential);
    state.credentials.push(proto::KeptCredential {
        sealed: if credential.secret.is_some() {
            Vec::new()
        } else {
            change.sealed
        },
        credential: Some(credential),
    });
    Ok(answer)
}

pub fn change(state: &mut proto::State, change: proto::UpdateCredential) -> Applied {
    let at = at(state, &change.credential)?;
    if let Some(proto::update_credential::Password::Secret(secret)) = &change.password {
        secret_exists(state, secret)?;
    }
    if change.username.as_deref() == Some("") {
        return Err(malformed("a user name that is not empty"));
    }
    if let Some(by) = &change.described {
        within_limits(by)?;
    }
    let kept = &mut state.credentials[at];
    match change.password {
        Some(proto::update_credential::Password::Sealed(sealed)) => {
            kept.sealed = sealed;
            credential_mut(kept).secret = None;
        }
        Some(proto::update_credential::Password::Secret(secret)) => {
            kept.sealed.clear();
            credential_mut(kept).secret = Some(secret);
        }
        None => {}
    }
    let credential = credential_mut(kept);
    if let Some(username) = change.username {
        credential.username = username;
    }
    update(credential, change.described)
}

pub fn remove(state: &mut proto::State, change: proto::RemoveCredential) -> Applied {
    let at = at(state, &change.credential)?;
    state.credentials.remove(at);
    Ok(removed(change.credential))
}

pub fn refers_to(state: &proto::State, secret: &model::SecretRef) -> bool {
    state
        .credentials
        .iter()
        .filter_map(|kept| kept.credential.as_ref())
        .any(|credential| credential.secret.as_ref() == Some(secret))
}

pub fn signs_in(
    state: &proto::State,
    credential: &str,
    image: &str,
) -> Result<proto::ImageCredentials, Refusal> {
    let kept = &state.credentials[at(state, credential)?];
    let known = kept.credential.clone().unwrap_or_default();
    let wanted = registry_of(image);
    if known.registry != wanted {
        return Err(model::OtherRegistry {
            credential: known.id,
            registry: wanted,
            image: String::from(image),
        }
        .into());
    }
    let password = match known.secret {
        Some(secret) => proto::image_credentials::Password::Secret(secret),
        None => proto::image_credentials::Password::Sealed(kept.sealed.clone()),
    };
    Ok(proto::ImageCredentials {
        username: known.username,
        password: Some(password),
    })
}
