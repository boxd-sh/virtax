use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, IsTerminal, Read};
use std::path::Path;

use clap::{Args, Subcommand, ValueHint};
use nix::sys::termios::{self, LocalFlags, SetArg};

use virtax_control_api::secret as api;
use virtax_machine::proto as model;

use crate::Ran;
use crate::about;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::Failure;
use crate::json;
use crate::out::{Item, Status, Table, View};
use crate::shown;
use crate::words::{self, Describe, Filter, Redescribe, SecretRef};

const INTERRUPTED: u8 = 130;
const DASH: &str = "-";

#[derive(Subcommand)]
pub enum Secret {
    #[command(about = "Set a secret's value, making it or replacing it")]
    Set(Set),
    #[command(about = "Make a store hold exactly these secrets; any other secret in it goes")]
    SetAll(SetAll),
    #[command(about = "Remove a secret that nothing refers to")]
    Remove(Remove),
    #[command(about = "Stores of secrets", subcommand)]
    Store(Store),
}

impl Secret {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::Set(command) => command.run(cx).await,
            Self::SetAll(command) => command.run(cx).await,
            Self::Remove(command) => command.run(cx).await,
            Self::Store(command) => command.run(cx).await,
        }
    }
}

#[derive(Subcommand)]
pub enum Store {
    #[command(about = "Create a store of secrets, with its secrets when they are given")]
    Create(StoreCreate),
    #[command(about = "Show a store and the names of its secrets")]
    Get(StoreGet),
    #[command(about = "List stores of secrets")]
    List(StoreList),
    #[command(about = "Change a store's name, labels or tags")]
    Update(StoreUpdate),
    #[command(about = "Remove a store none of whose secrets anything refers to")]
    Remove(StoreRemove),
}

impl Store {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::Create(command) => command.run(cx).await,
            Self::Get(command) => command.run(cx).await,
            Self::List(command) => command.run(cx).await,
            Self::Update(command) => command.run(cx).await,
            Self::Remove(command) => command.run(cx).await,
        }
    }
}

#[derive(Args, Clone, Debug, Default)]
pub struct Values {
    #[arg(
        long,
        value_parser = words::pair,
        help = "a secret and the file that holds its value, NAME=PATH, or NAME=- for standard input; give it once for each secret"
    )]
    secret: Vec<(String, String)>,
    #[arg(
        long,
        value_hint = ValueHint::FilePath,
        help = "a file of lines NAME=VALUE, each a secret; empty lines and lines that start with # are skipped"
    )]
    env_file: Option<String>,
}

impl Values {
    pub fn read(&self) -> Result<BTreeMap<String, Vec<u8>>, Failure> {
        let dashes = self
            .secret
            .iter()
            .map(|(_, path)| path.as_str())
            .chain(self.env_file.as_deref())
            .filter(|path| *path == DASH)
            .count();
        if dashes > 1 {
            return Err(Failure::invalid(
                "standard input can be read only once; give - for one secret or the env file, not more",
            ));
        }
        let mut values = BTreeMap::new();
        for (name, path) in &self.secret {
            put(&mut values, name.clone(), whole(path)?)?;
        }
        if let Some(path) = &self.env_file {
            let text = whole(path)?;
            let text = String::from_utf8(text).map_err(|_| {
                Failure::invalid("the env file is not text").detail("file", path.clone())
            })?;
            for (number, line) in text.lines().enumerate() {
                let line = line.strip_suffix('\r').unwrap_or(line);
                if line.trim().is_empty() || line.starts_with('#') {
                    continue;
                }
                let (name, value) = words::pair(line).map_err(|_| {
                    Failure::invalid("a line of the env file is not NAME=VALUE")
                        .detail("file", path.clone())
                        .detail("line", number + 1)
                })?;
                put(&mut values, name, value.into_bytes())?;
            }
        }
        Ok(values)
    }
}

fn put(
    values: &mut BTreeMap<String, Vec<u8>>,
    name: String,
    value: Vec<u8>,
) -> Result<(), Failure> {
    if values.contains_key(&name) {
        return Err(Failure::invalid("a secret is given twice").detail("secret", name));
    }
    values.insert(name, value);
    Ok(())
}

fn whole(path: &str) -> Result<Vec<u8>, Failure> {
    let unread = |error: std::io::Error| {
        Failure::invalid("the file cannot be read")
            .detail("file", path.to_owned())
            .detail("error", error.to_string())
    };
    if path == DASH {
        let mut bytes = Vec::new();
        std::io::stdin()
            .lock()
            .read_to_end(&mut bytes)
            .map_err(unread)?;
        Ok(bytes)
    } else {
        std::fs::read(Path::new(path)).map_err(unread)
    }
}

enum Asked {
    Value(Vec<u8>),
    Interrupted,
}

async fn ask(cx: &Cx, secret: &SecretRef) -> Result<Asked, Failure> {
    let stdin = std::io::stdin();
    let unread = |error: nix::Error| {
        Failure::invalid("standard input cannot be read").detail("error", error.to_string())
    };
    let before = termios::tcgetattr(&stdin).map_err(unread)?;
    let mut hidden = before.clone();
    hidden.local_flags.remove(LocalFlags::ECHO);
    hidden.local_flags.insert(LocalFlags::ECHONL);
    cx.out.status(
        Status::Doing,
        &format!(
            "Type the value of the secret {}, then press Enter",
            shown::secret_word(secret)
        ),
    );
    termios::tcsetattr(&stdin, SetArg::TCSANOW, &hidden).map_err(unread)?;
    let (sender, line) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = std::io::stdin().lock().read_until(b'\n', &mut bytes);
        let _ = sender.send(read.map(|_| bytes));
    });
    let asked = tokio::select! {
        line = line => Some(line),
        _ = tokio::signal::ctrl_c() => None,
    };
    let _ = termios::tcsetattr(&stdin, SetArg::TCSANOW, &before);
    match asked {
        None => Ok(Asked::Interrupted),
        Some(Ok(Ok(mut bytes))) => {
            if bytes.last() == Some(&b'\n') {
                bytes.pop();
            }
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
            Ok(Asked::Value(bytes))
        }
        Some(Ok(Err(error))) => {
            Err(Failure::invalid("standard input cannot be read")
                .detail("error", error.to_string()))
        }
        Some(Err(_)) => Err(Failure::invalid("standard input cannot be read")),
    }
}

#[derive(Args)]
pub struct Set {
    #[arg(
        value_name = "REF",
        value_parser = words::secret,
        add = completion::secret_word(),
        help = "the secret, STORE/NAME"
    )]
    secret: SecretRef,
    #[arg(
        long,
        value_hint = ValueHint::FilePath,
        help = "the file that holds its value; standard input, unless given"
    )]
    file: Option<String>,
}

impl Set {
    async fn run(self, cx: &mut Cx) -> Ran {
        let value = match self.file.as_deref() {
            Some(path) if path != DASH => whole(path)?,
            _ if std::io::stdin().is_terminal() => match ask(cx, &self.secret).await? {
                Asked::Value(value) => value,
                Asked::Interrupted => return Ok(INTERRUPTED),
            },
            _ => whole(DASH)?,
        };
        let request = api::SetRequest {
            secret: Some(about::secret_ref(&self.secret)),
            value,
        };
        let control = cx.control().await?;
        let store = control.secret.set(request).await?.into_inner();
        cx.out
            .answer(json::of(&store, STORE), holds(&store_seen(&store)));
        Ok(0)
    }
}

#[derive(Args)]
pub struct SetAll {
    #[arg(help = "the store", add = completion::thing(Thing::Store))]
    store: String,
    #[command(flatten)]
    values: Values,
}

impl SetAll {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::SetAllRequest {
            store: self.store,
            secrets: unordered(self.values.read()?),
        };
        let control = cx.control().await?;
        let store = control.secret.set_all(request).await?.into_inner();
        cx.out
            .answer(json::of(&store, STORE), holds(&store_seen(&store)));
        Ok(0)
    }
}

#[derive(Args)]
pub struct Remove {
    #[arg(
        value_name = "REF",
        value_parser = words::secret,
        add = completion::secret_word(),
        help = "the secret, STORE/NAME"
    )]
    secret: SecretRef,
}

impl Remove {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::RemoveRequest {
            secret: Some(about::secret_ref(&self.secret)),
        };
        let control = cx.control().await?;
        let store = control.secret.remove(request).await?.into_inner();
        cx.out
            .answer(json::of(&store, STORE), holds(&store_seen(&store)));
        Ok(0)
    }
}

#[derive(Args)]
pub struct StoreCreate {
    #[command(flatten)]
    describe: Describe,
    #[command(flatten)]
    values: Values,
}

impl StoreCreate {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::CreateStoreRequest {
            secrets: unordered(self.values.read()?),
            described: Some(about::described(&self.describe)),
        };
        let control = cx.control().await?;
        let store = control.secret.create_store(request).await?.into_inner();
        cx.out
            .answer(json::of(&store, STORE), store_item(&store_seen(&store)));
        Ok(0)
    }
}

#[derive(Args)]
pub struct StoreGet {
    #[arg(help = "the store", add = completion::thing(Thing::Store))]
    id: String,
}

impl StoreGet {
    async fn run(self, cx: &mut Cx) -> Ran {
        let control = cx.control().await?;
        let store = control
            .secret
            .get_store(api::GetStoreRequest { store: self.id })
            .await?
            .into_inner();
        cx.out
            .answer(json::of(&store, STORE), store_item(&store_seen(&store)));
        Ok(0)
    }
}

#[derive(Args)]
pub struct StoreList {
    #[command(flatten)]
    filter: Filter,
}

impl StoreList {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::ListStoresRequest {
            matching: Some(about::matching(&self.filter)),
        };
        let control = cx.control().await?;
        let answer = control.secret.list_stores(request).await?.into_inner();
        let seen: Vec<StoreSeen> = answer.stores.iter().map(store_seen).collect();
        cx.out.answer(
            json::of(&answer, "virtax.control.secret.ListStoresAnswer"),
            store_table(&seen),
        );
        Ok(0)
    }
}

#[derive(Args)]
pub struct StoreUpdate {
    #[arg(help = "the store", add = completion::thing(Thing::Store))]
    id: String,
    #[command(flatten)]
    redescribe: Redescribe,
}

impl StoreUpdate {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::UpdateStoreRequest {
            store: self.id,
            described: Some(about::redescribed(&self.redescribe)),
        };
        let control = cx.control().await?;
        let store = control.secret.update_store(request).await?.into_inner();
        cx.out
            .answer(json::of(&store, STORE), store_item(&store_seen(&store)));
        Ok(0)
    }
}

#[derive(Args)]
pub struct StoreRemove {
    #[arg(help = "the store", add = completion::thing(Thing::Store))]
    id: String,
}

impl StoreRemove {
    async fn run(self, cx: &mut Cx) -> Ran {
        let control = cx.control().await?;
        let answer = control
            .secret
            .remove_store(api::RemoveStoreRequest { store: self.id })
            .await?
            .into_inner();
        cx.out.answer(
            json::of(&answer, "virtax.control.secret.RemoveStoreAnswer"),
            store_removed(&answer.removed),
        );
        Ok(0)
    }
}

const STORE: &str = "virtax.machine.SecretStore";

fn unordered(values: BTreeMap<String, Vec<u8>>) -> HashMap<String, Vec<u8>> {
    values.into_iter().collect()
}

fn store_seen(store: &model::SecretStore) -> StoreSeen {
    StoreSeen {
        id: store.id.clone(),
        name: about::named(&store.name),
        secrets: store.secrets.clone(),
        labels: about::sorted(&store.labels),
        tags: store.tags.clone(),
    }
}

pub struct StoreSeen {
    pub id: String,
    pub name: Option<String>,
    pub secrets: Vec<String>,
    pub labels: BTreeMap<String, String>,
    pub tags: Vec<String>,
}

pub fn store_item(store: &StoreSeen) -> View {
    View::Item(Item {
        fields: vec![
            ("ID", store.id.clone().into()),
            ("Name", store.name.clone().into()),
            ("Secrets", store.secrets.clone().into()),
            ("Labels", shown::labelled(&store.labels).into()),
            ("Tags", store.tags.clone().into()),
        ],
    })
}

pub fn holds(store: &StoreSeen) -> View {
    let held = if store.secrets.is_empty() {
        "no secrets".to_owned()
    } else {
        store.secrets.join(", ")
    };
    View::Text(format!("The store {} holds {held}.", store.id))
}

pub fn store_table(stores: &[StoreSeen]) -> View {
    View::Table(Table {
        headings: vec!["ID", "NAME", "SECRETS"],
        rows: stores
            .iter()
            .map(|store| {
                vec![
                    store.id.clone().into(),
                    store.name.clone().into(),
                    store.secrets.len().to_string().into(),
                ]
            })
            .collect(),
        empty: "No stores.",
    })
}

pub fn store_removed(id: &str) -> View {
    View::Text(format!("Removed the store {id}."))
}
