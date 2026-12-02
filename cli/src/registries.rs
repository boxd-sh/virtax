use clap::{Args, Subcommand};
use serde_json::json;
use virtax::{Password, RegistryCredential};

use crate::Ran;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::Failure;
use crate::json::Json;
use crate::machine::answer;
use crate::making::{described, filtered, redescribed};
use crate::out::{Item, Table, View};
use crate::storage::{named, standard_input};
use crate::words::{self, Describe, Filter, Redescribe, SecretRef};

#[derive(Args)]
pub struct PasswordFlags {
    #[arg(
        long,
        value_parser = words::secret,
        add = completion::secret_word(),
        help = "the secret that holds the password, STORE/SECRET"
    )]
    password: Option<SecretRef>,
    #[arg(long, help = "read the password from standard input")]
    password_stdin: bool,
}

impl PasswordFlags {
    fn given(self) -> Result<Option<Password>, Failure> {
        match (self.password, self.password_stdin) {
            (Some(_), true) => Err(Failure::invalid(
                "give --password or --password-stdin, not both",
            )),
            (Some(secret), false) => Ok(Some(Password::Secret(virtax::SecretRef::new(
                secret.store,
                secret.name,
            )))),
            (None, true) => Ok(Some(Password::Text(standard_input()?))),
            (None, false) => Ok(None),
        }
    }
}

fn credential_item(one: &RegistryCredential) -> View {
    let password = match &one.secret {
        Some(secret) => format!("from the secret {}/{}", secret.store, secret.name),
        None => "kept, never shown".to_owned(),
    };
    let fields = vec![
        ("ID", one.id.as_str().into()),
        ("Registry", one.registry.as_str().into()),
        ("User name", one.username.as_str().into()),
        ("Password", password.into()),
        ("Name", named(&one.name)),
        ("Labels", crate::shown::labelled(&one.labels).into()),
        ("Tags", one.tags.clone().into()),
    ];
    View::Item(Item { fields })
}

fn credential_table(credentials: &[RegistryCredential]) -> View {
    View::Table(Table {
        headings: vec!["ID", "REGISTRY", "USER", "NAME"],
        rows: credentials
            .iter()
            .map(|one| {
                vec![
                    one.id.as_str().into(),
                    one.registry.as_str().into(),
                    one.username.as_str().into(),
                    named(&one.name),
                ]
            })
            .collect(),
        empty: "No registry credentials.",
    })
}

#[derive(Args)]
pub struct CredentialCreate {
    #[arg(help = "the registry, as the names of its images begin, such as ghcr.io")]
    registry: String,
    #[arg(long, help = "the user to sign in as")]
    username: String,
    #[command(flatten)]
    password: PasswordFlags,
    #[command(flatten)]
    describe: Describe,
}

#[derive(Args)]
pub struct CredentialList {
    #[command(flatten)]
    filter: Filter,
    #[arg(long, help = "only those for this registry")]
    registry: Option<String>,
}

#[derive(Args)]
pub struct CredentialId {
    #[arg(help = "the credentials", add = completion::thing(Thing::RegistryCredential))]
    id: String,
}

#[derive(Args)]
pub struct CredentialUpdate {
    #[arg(help = "the credentials", add = completion::thing(Thing::RegistryCredential))]
    id: String,
    #[arg(long, help = "the user to sign in as from now on")]
    username: Option<String>,
    #[command(flatten)]
    password: PasswordFlags,
    #[command(flatten)]
    redescribe: Redescribe,
}

#[derive(Subcommand)]
pub enum RegistryCredentials {
    #[command(about = "Save a sign-in for a registry, to fetch its private images with")]
    Create(CredentialCreate),
    #[command(about = "Show registry credentials, without the password")]
    Get(CredentialId),
    #[command(about = "List registry credentials")]
    List(CredentialList),
    #[command(
        about = "Change the user name, the password, the name, the labels or the tags of registry credentials"
    )]
    Update(CredentialUpdate),
    #[command(about = "Remove registry credentials")]
    Remove(CredentialId),
}

impl RegistryCredentials {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let out = cx.out;
        match self {
            Self::Create(command) => {
                let Some(password) = command.password.given()? else {
                    return Err(Failure::invalid(
                        "give the password with --password or --password-stdin",
                    ));
                };
                let create = cx.client().await?.registry_credentials().create(
                    command.registry,
                    command.username,
                    password,
                );
                let made = described!(create, &command.describe).await?;
                out.answer(answer(&made), credential_item(&made));
            }
            Self::Get(command) => {
                let one = cx
                    .client()
                    .await?
                    .registry_credentials()
                    .get(command.id)
                    .await?;
                out.answer(answer(&one), credential_item(&one));
            }
            Self::List(command) => {
                let mut list = filtered!(
                    cx.client().await?.registry_credentials().list(),
                    &command.filter
                );
                if let Some(registry) = command.registry {
                    list = list.registry(registry);
                }
                let credentials = list.await?;
                out.answer(
                    Json::from(json!({ "credentials": answer(&credentials).value() })),
                    credential_table(&credentials),
                );
            }
            Self::Update(command) => {
                let password = command.password.given()?;
                let mut update = cx.client().await?.registry_credential(command.id).update();
                if let Some(username) = command.username {
                    update = update.username(username);
                }
                if let Some(password) = password {
                    update = update.password(password);
                }
                let one = redescribed!(update, &command.redescribe).await?;
                out.answer(answer(&one), credential_item(&one));
            }
            Self::Remove(command) => {
                let gone = cx
                    .client()
                    .await?
                    .registry_credential(command.id)
                    .remove()
                    .await?;
                out.answer(
                    Json::from(json!({ "removed": gone.as_str() })),
                    View::Text(format!("Removed the registry credentials {gone}.")),
                );
            }
        }
        Ok(0)
    }
}
