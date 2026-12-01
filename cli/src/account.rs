#![expect(dead_code, reason = "the views wait for the control API's answers")]

use clap::{Args, Subcommand};

use crate::Ran;
use crate::api;
use crate::cluster::{INTERRUPTED, interruptible};
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::Failure;
use crate::out::{Item, Status, Table, View};
use crate::shown;
use crate::storage::About;
use crate::words::{self, Describe, Filter, Redescribe};

fn unwired() -> Failure {
    Failure::unavailable("not wired to the API yet")
}

async fn computer() -> String {
    let named = tokio::process::Command::new("hostname")
        .output()
        .await
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty());
    match named {
        Some(name) => format!("vx on {name}"),
        None => "vx".to_owned(),
    }
}

fn signed_in(api: &str, email: &str, until: jiff::Timestamp) -> View {
    View::Text(format!(
        "Signed in to {api} as {email} until {}.",
        shown::when(until)
    ))
}

#[derive(Args)]
pub struct Login {
    #[arg(
        long,
        help = "the API's name in DNS; else VIRTAX_API, else the API signed in to last"
    )]
    api: Option<String>,
}

impl Login {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let to = match self.api {
            Some(to) => to,
            None => api::api()?,
        };
        let what = computer().await;
        let _ = (to, what);
        match interruptible(async { Err::<(), Failure>(unwired()) }).await {
            None => Ok(INTERRUPTED),
            Some(waited) => waited.map(|()| {
                cx.out.status(Status::Doing, "Waiting for approval…");
                0
            }),
        }
    }
}

#[derive(Args)]
pub struct Logout {}

impl Logout {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx.control()?;
        Err(unwired())
    }
}

pub enum With {
    Session,
    Key(String),
}

pub struct Me {
    pub email: String,
    pub name: Option<String>,
    pub person: String,
    pub api: String,
    pub with: With,
}

fn me_item(me: &Me) -> View {
    let with = match &me.with {
        With::Session => "a session".to_owned(),
        With::Key(key) => format!("the API key {key}"),
    };
    View::Item(Item {
        fields: vec![
            ("Email", me.email.as_str().into()),
            ("Name", me.name.clone().into()),
            ("Person", me.person.as_str().into()),
            ("API", me.api.as_str().into()),
            ("With", with.into()),
        ],
    })
}

#[derive(Args)]
pub struct Whoami {}

impl Whoami {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx.control()?;
        Err(unwired())
    }
}

pub struct KeyShown {
    pub id: String,
    pub name: Option<String>,
    pub made: jiff::Timestamp,
    pub expires: Option<jiff::Timestamp>,
    pub used: Option<jiff::Timestamp>,
    pub about: About,
}

fn expires(at: Option<jiff::Timestamp>) -> String {
    at.map_or_else(|| "never".to_owned(), shown::when)
}

fn key_item(key: &KeyShown) -> View {
    let mut fields = vec![
        ("ID", key.id.as_str().into()),
        ("Name", key.name.clone().into()),
        ("Made", shown::when(key.made).into()),
        ("Expires", expires(key.expires).into()),
        ("Used", key.used.map(shown::when).into()),
    ];
    fields.extend(key.about.fields());
    View::Item(Item { fields })
}

fn made_item(key: &KeyShown, secret: &str) -> View {
    let mut fields = vec![
        ("ID", key.id.as_str().into()),
        ("Secret", secret.into()),
        ("Name", key.name.clone().into()),
        ("Expires", expires(key.expires).into()),
    ];
    fields.extend(key.about.fields());
    View::Item(Item { fields })
}

fn key_table(keys: &[KeyShown]) -> View {
    View::Table(Table {
        headings: vec!["ID", "NAME", "MADE", "EXPIRES", "USED"],
        rows: keys
            .iter()
            .map(|key| {
                vec![
                    key.id.as_str().into(),
                    key.name.clone().into(),
                    shown::when(key.made).into(),
                    expires(key.expires).into(),
                    key.used.map(shown::when).into(),
                ]
            })
            .collect(),
        empty: "No API keys.",
    })
}

#[derive(Args)]
pub struct KeyCreate {
    #[command(flatten)]
    describe: Describe,
    #[arg(
        long,
        value_parser = words::time,
        help = "when the key stops working by itself, such as 90d or 2027-01-01T00:00:00Z; never, unless given"
    )]
    expires: Option<jiff::Timestamp>,
}

#[derive(Args)]
pub struct KeyList {
    #[command(flatten)]
    filter: Filter,
}

#[derive(Args)]
pub struct KeyId {
    #[arg(help = "the key", add = completion::thing(Thing::Key))]
    id: String,
}

#[derive(Args)]
pub struct KeyUpdate {
    #[arg(help = "the key", add = completion::thing(Thing::Key))]
    id: String,
    #[command(flatten)]
    redescribe: Redescribe,
}

#[derive(Subcommand)]
pub enum Key {
    #[command(about = "Make an API key for a program to call the API as you")]
    Create(KeyCreate),
    #[command(about = "List your API keys")]
    List(KeyList),
    #[command(about = "Show one of your API keys")]
    Get(KeyId),
    #[command(about = "Change an API key's name, labels or tags")]
    Update(KeyUpdate),
    #[command(about = "Stop an API key from working, from now on")]
    Revoke(KeyId),
}

const SHOWN_ONCE: &str = "the secret is shown this once and cannot be got again; give it to the program as VIRTAX_API_KEY";

fn revoked(id: &str) -> View {
    View::Text(format!("Revoked the API key {id}."))
}

impl Key {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx.control()?;
        match self {
            Self::Create(_) | Self::List(_) | Self::Get(_) | Self::Update(_) | Self::Revoke(_) => {
                Err(unwired())
            }
        }
    }
}
