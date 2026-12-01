use std::collections::BTreeMap;
use std::path::PathBuf;

use clap::{Args, Subcommand, ValueHint};

use virtax_cluster::proto as cluster;
use virtax_control_api::gateway as api;

use crate::Ran;
use crate::about;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::Failure;
use crate::json;
use crate::out::{Item, Table, View};
use crate::shown;
use crate::words::{self, Describe, Filter, Ports, Redescribe};

#[derive(Subcommand)]
pub enum Gateway {
    #[command(about = "Make an SSH gateway to an oci machine, on a port taken from a range")]
    Create(Create),
    #[command(about = "Show an SSH gateway, its host key and the keys that may sign in")]
    Get(Get),
    #[command(about = "List the SSH gateways")]
    List(List),
    #[command(about = "Change an SSH gateway's name, labels and tags")]
    Update(Update),
    #[command(about = "Have an SSH gateway's clients land in another machine, or nowhere")]
    Point(Point),
    #[command(about = "Say which addresses an SSH gateway answers")]
    Allow(Allow),
    #[command(about = "Let one more key sign in at an SSH gateway")]
    Authorize(Authorize),
    #[command(about = "Stop a key signing in at an SSH gateway, and end its sessions")]
    Revoke(Revoke),
    #[command(about = "Remove an SSH gateway, and end its sessions")]
    Remove(Remove),
}

impl Gateway {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::Create(command) => command.run(cx).await,
            Self::Get(command) => command.run(cx).await,
            Self::List(command) => command.run(cx).await,
            Self::Update(command) => command.run(cx).await,
            Self::Point(command) => command.run(cx).await,
            Self::Allow(command) => command.run(cx).await,
            Self::Authorize(command) => command.run(cx).await,
            Self::Revoke(command) => command.run(cx).await,
            Self::Remove(command) => command.run(cx).await,
        }
    }
}

#[derive(Args)]
pub struct Create {
    #[arg(value_name = "NAME", help = "the range", add = completion::thing(Thing::Range))]
    range: String,
    #[command(flatten)]
    describe: Describe,
    #[arg(long, help = "the outside address; any of the range's, unless given")]
    address: Option<String>,
    #[arg(
        long,
        value_parser = words::ports,
        help = "the port, or any free one of a span; any free port, unless given"
    )]
    port: Option<Ports>,
    #[arg(
        long,
        help = "the machine clients land in; none, unless given",
        add = completion::thing(Thing::Machine)
    )]
    to: Option<String>,
    #[arg(
        long,
        value_parser = words::block,
        help = "answer only clients from these addresses; give it once for each block; everyone, unless given"
    )]
    from: Vec<String>,
    #[arg(
        long,
        value_hint = ValueHint::FilePath,
        help = "a file here that holds a public key that may sign in, such as ~/.ssh/id_ed25519.pub; give it once for each key"
    )]
    key: Vec<String>,
}

impl Create {
    async fn run(self, cx: &mut Cx) -> Ran {
        let keys = self
            .key
            .iter()
            .map(|file| {
                public_key(file).map(|key| api::GatewayKey {
                    key,
                    users: Vec::new(),
                    name: None,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let request = api::CreateRequest {
            range: self.range,
            address: self.address,
            port: self.port.map(about::port_or_range),
            to: self.to,
            from: about::blocks(self.from),
            keys,
            described: Some(about::described(&self.describe)),
        };
        let control = cx.control().await?;
        let gateway = control.gateway.create(request).await?.into_inner();
        answer_gateway(cx, &gateway);
        Ok(0)
    }
}

#[derive(Args)]
pub struct Get {
    #[arg(help = "the gateway", add = completion::thing(Thing::Gateway))]
    id: String,
}

impl Get {
    async fn run(self, cx: &mut Cx) -> Ran {
        let control = cx.control().await?;
        let gateway = control
            .gateway
            .get(api::GetRequest { gateway: self.id })
            .await?
            .into_inner();
        answer_gateway(cx, &gateway);
        Ok(0)
    }
}

#[derive(Args)]
pub struct List {
    #[command(flatten)]
    filter: Filter,
    #[arg(long, help = "only those of this range", add = completion::thing(Thing::Range))]
    range: Option<String>,
    #[arg(
        long,
        help = "only those that point at this machine",
        add = completion::thing(Thing::Machine)
    )]
    machine: Option<String>,
}

impl List {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::ListRequest {
            range: self.range,
            machine: self.machine,
            matching: Some(about::matching(&self.filter)),
        };
        let control = cx.control().await?;
        let answer = control.gateway.list(request).await?.into_inner();
        let seen: Vec<GatewaySeen> = answer.gateways.iter().map(gateway_seen).collect();
        cx.out.answer(
            json::of(&answer, "virtax.control.gateway.ListAnswer"),
            gateway_table(&seen),
        );
        Ok(0)
    }
}

#[derive(Args)]
pub struct Update {
    #[arg(help = "the gateway", add = completion::thing(Thing::Gateway))]
    id: String,
    #[command(flatten)]
    redescribe: Redescribe,
}

impl Update {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::UpdateRequest {
            gateway: self.id,
            described: Some(about::redescribed(&self.redescribe)),
        };
        let control = cx.control().await?;
        let gateway = control.gateway.update(request).await?.into_inner();
        answer_gateway(cx, &gateway);
        Ok(0)
    }
}

#[derive(Args)]
pub struct Point {
    #[arg(help = "the gateway", add = completion::thing(Thing::Gateway))]
    id: String,
    #[arg(
        long,
        help = "the machine; nowhere, unless given",
        add = completion::thing(Thing::Machine)
    )]
    to: Option<String>,
}

impl Point {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::PointRequest {
            gateway: self.id,
            to: self.to,
        };
        let control = cx.control().await?;
        let gateway = control.gateway.point(request).await?.into_inner();
        answer_gateway(cx, &gateway);
        Ok(0)
    }
}

#[derive(Args)]
pub struct Allow {
    #[arg(help = "the gateway", add = completion::thing(Thing::Gateway))]
    id: String,
    #[arg(
        long,
        value_parser = words::block,
        help = "answer only clients from these addresses; give it once for each block; everyone, unless given"
    )]
    from: Vec<String>,
}

impl Allow {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::AllowRequest {
            gateway: self.id,
            from: about::blocks(self.from),
        };
        let control = cx.control().await?;
        let gateway = control.gateway.allow(request).await?.into_inner();
        answer_gateway(cx, &gateway);
        Ok(0)
    }
}

#[derive(Args)]
pub struct Authorize {
    #[arg(help = "the gateway", add = completion::thing(Thing::Gateway))]
    id: String,
    #[arg(
        value_hint = ValueHint::FilePath,
        help = "a file here that holds the public key, such as ~/.ssh/id_ed25519.pub"
    )]
    file: String,
    #[command(flatten)]
    describe: Describe,
    #[arg(
        long,
        help = "a user inside the machine the key may sign in as; give it once for each; any user, unless given"
    )]
    user: Vec<String>,
}

impl Authorize {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::AuthorizeRequest {
            gateway: self.id,
            key: public_key(&self.file)?,
            users: self.user,
            described: Some(about::described(&self.describe)),
        };
        let control = cx.control().await?;
        let key = control.gateway.authorize(request).await?.into_inner();
        cx.out.answer(
            json::of(&key, "virtax.cluster.SshKey"),
            authorized(&key.id, &key.fingerprint),
        );
        Ok(0)
    }
}

#[derive(Args)]
pub struct Revoke {
    #[arg(help = "the gateway", add = completion::thing(Thing::Gateway))]
    id: String,
    #[arg(help = "the key")]
    key: String,
}

impl Revoke {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::RevokeRequest {
            gateway: self.id,
            key: self.key,
        };
        let control = cx.control().await?;
        let answer = control.gateway.revoke(request).await?.into_inner();
        cx.out.answer(
            json::of(&answer, "virtax.control.gateway.RevokeAnswer"),
            revoked(&answer.revoked),
        );
        Ok(0)
    }
}

#[derive(Args)]
pub struct Remove {
    #[arg(help = "the gateway", add = completion::thing(Thing::Gateway))]
    id: String,
}

impl Remove {
    async fn run(self, cx: &mut Cx) -> Ran {
        let control = cx.control().await?;
        let answer = control
            .gateway
            .remove(api::RemoveRequest { gateway: self.id })
            .await?
            .into_inner();
        cx.out.answer(
            json::of(&answer, "virtax.control.gateway.RemoveAnswer"),
            removed(&answer.removed),
        );
        Ok(0)
    }
}

fn answer_gateway(cx: &Cx, gateway: &cluster::Gateway) {
    cx.out.answer(
        json::of(gateway, "virtax.cluster.Gateway"),
        gateway_item(&gateway_seen(gateway)),
    );
}

fn gateway_seen(gateway: &cluster::Gateway) -> GatewaySeen {
    GatewaySeen {
        id: gateway.id.clone(),
        name: about::named(&gateway.name),
        range: gateway.range.clone(),
        address: gateway.address.clone(),
        port: about::port(gateway.port),
        to: gateway.to.clone(),
        from: gateway.from.clone(),
        host_key: gateway
            .host_key
            .as_ref()
            .map(|key| key.fingerprint.clone())
            .unwrap_or_default(),
        keys: gateway
            .keys
            .iter()
            .map(|key| KeySeen {
                id: key.id.clone(),
                fingerprint: key.fingerprint.clone(),
                name: about::named(&key.name),
                users: key.users.clone(),
            })
            .collect(),
        labels: about::sorted(&gateway.labels),
        tags: gateway.tags.clone(),
    }
}

fn here(file: &str) -> PathBuf {
    match (file.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(file),
    }
}

pub fn public_key(file: &str) -> Result<String, Failure> {
    let text = std::fs::read_to_string(here(file)).map_err(|error| {
        Failure::invalid("the file cannot be read")
            .detail("file", file)
            .detail("error", error.to_string())
    })?;
    let text = text.trim();
    if text.starts_with("-----BEGIN") || text.contains("PRIVATE KEY") {
        return Err(
            Failure::invalid("the file holds a private key; nothing of it is sent")
                .detail("file", file),
        );
    }
    one_line(text).map(str::to_owned).ok_or_else(|| {
        Failure::invalid("the file does not hold a public key in OpenSSH's one-line form")
            .detail("file", file)
    })
}

fn one_line(text: &str) -> Option<&str> {
    if text.lines().count() != 1 {
        return None;
    }
    let mut words = text.split_ascii_whitespace();
    let kind = words.next()?;
    let body = words.next()?;
    let kind_fits = kind
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"-@.".contains(&byte));
    let body_fits = body.len().is_multiple_of(4)
        && body
            .trim_end_matches('=')
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/');
    (kind_fits && body_fits).then_some(text)
}

pub struct KeySeen {
    pub id: String,
    pub fingerprint: String,
    pub name: Option<String>,
    pub users: Vec<String>,
}

pub struct GatewaySeen {
    pub id: String,
    pub name: Option<String>,
    pub range: String,
    pub address: String,
    pub port: u16,
    pub to: Option<String>,
    pub from: Vec<String>,
    pub host_key: String,
    pub keys: Vec<KeySeen>,
    pub labels: BTreeMap<String, String>,
    pub tags: Vec<String>,
}

fn key_line(key: &KeySeen) -> String {
    let mut line = format!("{}  {}", key.id, key.fingerprint);
    if let Some(name) = &key.name {
        line.push_str(&format!("  {name}"));
    }
    if !key.users.is_empty() {
        line.push_str(&format!("  as {}", key.users.join(", ")));
    }
    line
}

pub fn gateway_item(gateway: &GatewaySeen) -> View {
    let to = gateway
        .to
        .clone()
        .unwrap_or_else(|| "nothing: every sign-in is refused".to_owned());
    View::Item(Item {
        fields: vec![
            ("ID", gateway.id.clone().into()),
            ("Name", gateway.name.clone().into()),
            (
                "Address",
                format!("{}:{}", gateway.address, gateway.port).into(),
            ),
            ("Range", gateway.range.clone().into()),
            ("To", to.into()),
            ("From", shown::allowed(&gateway.from).into()),
            ("Host key", gateway.host_key.clone().into()),
            (
                "Keys",
                gateway.keys.iter().map(key_line).collect::<Vec<_>>().into(),
            ),
            (
                "Connect",
                format!("ssh -p {} USER@{}", gateway.port, gateway.address).into(),
            ),
            ("Labels", shown::labelled(&gateway.labels).into()),
            ("Tags", gateway.tags.clone().into()),
        ],
    })
}

pub fn gateway_table(gateways: &[GatewaySeen]) -> View {
    View::Table(Table {
        headings: vec!["ID", "NAME", "ADDRESS", "TO", "KEYS"],
        rows: gateways
            .iter()
            .map(|gateway| {
                vec![
                    gateway.id.clone().into(),
                    gateway.name.clone().into(),
                    format!("{}:{}", gateway.address, gateway.port).into(),
                    gateway.to.clone().into(),
                    gateway.keys.len().to_string().into(),
                ]
            })
            .collect(),
        empty: "No SSH gateways.",
    })
}

pub fn authorized(id: &str, fingerprint: &str) -> View {
    View::Text(format!("Authorized the key {id} ({fingerprint})."))
}

pub fn revoked(id: &str) -> View {
    View::Text(format!("Revoked the key {id}."))
}

pub fn removed(id: &str) -> View {
    View::Text(format!("Removed the gateway {id}."))
}
