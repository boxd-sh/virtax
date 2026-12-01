#![expect(dead_code, reason = "the views wait for the control API's messages")]

use clap::{Args, Subcommand};

use crate::Ran;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::Failure;
use crate::out::{Item, Table, View};
use crate::shown;
use crate::words::SecretRef;

#[derive(Subcommand)]
pub enum HostService {
    #[command(about = "Show a host service")]
    Get(HostGet),
    #[command(about = "List the host services every worker runs")]
    List(HostList),
}

impl HostService {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::Get(command) => command.run(cx).await,
            Self::List(command) => command.run(cx).await,
        }
    }
}

#[derive(Args)]
pub struct HostGet {
    #[arg(help = "the host service", add = completion::thing(Thing::HostService))]
    name: String,
}

impl HostGet {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct HostList {}

impl HostList {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Subcommand)]
pub enum GuestService {
    #[command(about = "Show a guest service")]
    Get(GuestGet),
    #[command(about = "List the guest services a machine can be given")]
    List(GuestList),
}

impl GuestService {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::Get(command) => command.run(cx).await,
            Self::List(command) => command.run(cx).await,
        }
    }
}

#[derive(Args)]
pub struct GuestGet {
    #[arg(help = "the guest service", add = completion::thing(Thing::GuestService))]
    name: String,
}

impl GuestGet {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct GuestList {}

impl GuestList {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

fn unwired() -> Failure {
    Failure::unavailable("not wired to the API yet")
}

pub enum Variable {
    Value(String),
    Secret(SecretRef),
}

pub struct HostServiceSeen {
    pub name: String,
    pub at: String,
    pub image: String,
    pub command: Vec<String>,
    pub args: Vec<String>,
    pub config: Option<serde_json::Value>,
    pub variables: Vec<(String, Variable)>,
}

fn nonempty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

pub fn host_service_item(service: &HostServiceSeen) -> View {
    let command = nonempty(
        service
            .command
            .iter()
            .chain(&service.args)
            .cloned()
            .collect::<Vec<_>>()
            .join(" "),
    );
    let variables: Vec<String> = service
        .variables
        .iter()
        .map(|(name, value)| match value {
            Variable::Value(value) => format!("{name}={value}"),
            Variable::Secret(secret) => format!("{name} from {}", shown::secret_word(secret)),
        })
        .collect();
    View::Item(Item {
        fields: vec![
            ("Name", service.name.clone().into()),
            ("Address", service.at.clone().into()),
            ("Image", service.image.clone().into()),
            ("Command", command.into()),
            (
                "Config",
                service
                    .config
                    .as_ref()
                    .map(|config| config.to_string())
                    .into(),
            ),
            ("Variables", variables.into()),
        ],
    })
}

pub fn host_service_table(services: &[HostServiceSeen]) -> View {
    View::Table(Table {
        headings: vec!["NAME", "ADDRESS", "IMAGE"],
        rows: services
            .iter()
            .map(|service| {
                vec![
                    service.name.clone().into(),
                    service.at.clone().into(),
                    service.image.clone().into(),
                ]
            })
            .collect(),
        empty: "No host services.",
    })
}

pub struct GuestServiceSeen {
    pub name: String,
    pub image: String,
    pub command: Vec<String>,
    pub hooks: Vec<String>,
    pub keeps: Option<String>,
}

pub fn guest_service_item(service: &GuestServiceSeen) -> View {
    View::Item(Item {
        fields: vec![
            ("Name", service.name.clone().into()),
            ("Image", service.image.clone().into()),
            ("Command", nonempty(service.command.join(" ")).into()),
            ("Hooks", service.hooks.clone().into()),
            ("Keeps", service.keeps.clone().into()),
        ],
    })
}

pub fn guest_service_table(services: &[GuestServiceSeen]) -> View {
    View::Table(Table {
        headings: vec!["NAME", "IMAGE", "HOOKS"],
        rows: services
            .iter()
            .map(|service| {
                vec![
                    service.name.clone().into(),
                    service.image.clone().into(),
                    service.hooks.clone().into(),
                ]
            })
            .collect(),
        empty: "No guest services.",
    })
}
