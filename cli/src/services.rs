use clap::{Args, Subcommand};

use virtax_cluster::proto as cluster;
use virtax_control_api::{guest_service as guests, host_service as hosts};

use crate::Ran;
use crate::about;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::json;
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
        let control = cx.control().await?;
        let service = control
            .host_service
            .get(hosts::GetRequest { service: self.name })
            .await?
            .into_inner();
        cx.out.answer(
            json::of(&service, "virtax.cluster.HostService"),
            host_service_item(&host_seen(&service)),
        );
        Ok(0)
    }
}

#[derive(Args)]
pub struct HostList {}

impl HostList {
    async fn run(self, cx: &mut Cx) -> Ran {
        let control = cx.control().await?;
        let answer = control
            .host_service
            .list(hosts::ListRequest {})
            .await?
            .into_inner();
        let seen: Vec<HostServiceSeen> = answer.host_services.iter().map(host_seen).collect();
        cx.out.answer(
            json::of(&answer, "virtax.control.host_service.ListAnswer"),
            host_service_table(&seen),
        );
        Ok(0)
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
        let control = cx.control().await?;
        let service = control
            .guest_service
            .get(guests::GetRequest { service: self.name })
            .await?
            .into_inner();
        cx.out.answer(
            json::of(&service, "virtax.cluster.GuestService"),
            guest_service_item(&guest_seen(&service)),
        );
        Ok(0)
    }
}

#[derive(Args)]
pub struct GuestList {}

impl GuestList {
    async fn run(self, cx: &mut Cx) -> Ran {
        let control = cx.control().await?;
        let answer = control
            .guest_service
            .list(guests::ListRequest {})
            .await?
            .into_inner();
        let seen: Vec<GuestServiceSeen> = answer.guest_services.iter().map(guest_seen).collect();
        cx.out.answer(
            json::of(&answer, "virtax.control.guest_service.ListAnswer"),
            guest_service_table(&seen),
        );
        Ok(0)
    }
}

fn host_seen(service: &cluster::HostService) -> HostServiceSeen {
    use cluster::host_service::variable::Value;
    let mut variables: Vec<(String, Variable)> = service
        .variables
        .iter()
        .filter_map(|(name, variable)| {
            let value = match variable.value.as_ref()? {
                Value::Text(text) => Variable::Value(text.clone()),
                Value::Secret(secret) => Variable::Secret(about::secret_word(Some(secret))),
            };
            Some((name.clone(), value))
        })
        .collect();
    variables.sort_by(|(one, _), (other, _)| one.cmp(other));
    HostServiceSeen {
        name: service.name.clone(),
        at: service.at.clone(),
        image: service.image.clone(),
        command: service.command.clone(),
        args: service.args.clone(),
        config: service.config.clone(),
        variables,
    }
}

fn guest_seen(service: &cluster::GuestService) -> GuestServiceSeen {
    GuestServiceSeen {
        name: service.name.clone(),
        image: service.image.clone(),
        command: service.command.clone(),
        hooks: service
            .hooks()
            .map(|hook| {
                match hook {
                    cluster::Hook::BeforeCapture => "before-capture",
                    cluster::Hook::AfterStartFromPoint => "after-start-from-point",
                    cluster::Hook::AfterWake => "after-wake",
                }
                .to_owned()
            })
            .collect(),
        keeps: service.keeps.clone(),
    }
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
    pub config: Option<String>,
    pub variables: Vec<(String, Variable)>,
}

fn one_line(config: &str) -> String {
    serde_json::from_str::<serde_json::Value>(config)
        .map_or_else(|_| config.to_owned(), |value| value.to_string())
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
            ("Config", service.config.as_deref().map(one_line).into()),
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
