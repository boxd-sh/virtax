#![expect(dead_code, reason = "the views wait for the control API's messages")]

use std::collections::BTreeMap;

use clap::{Args, Subcommand, ValueEnum};

use crate::Ran;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::Failure;
use crate::out::{Item, Status, Table, View};
use crate::shown;
use crate::words::{self, Describe, Filter, HostTarget, Redescribe};

#[derive(Subcommand)]
pub enum Host {
    #[command(about = "Make a machine reachable from the outside by a name in DNS")]
    Create(Create),
    #[command(about = "Show a host")]
    Get(Get),
    #[command(about = "List hosts")]
    List(List),
    #[command(about = "Change a host's name, labels or tags")]
    Update(Update),
    #[command(about = "Send a host's connections to another machine or port")]
    Route(Route),
    #[command(about = "Show another certificate for a host")]
    Certify(Certify),
    #[command(about = "Let only callers from some addresses reach a host, or everyone")]
    Allow(Allow),
    #[command(
        about = "Start each new connection to the machine with the PROXY protocol's header, or stop"
    )]
    ProxyProtocol(ProxyProtocol),
    #[command(
        about = "Wait until a host is ready: its name resolves and its certificate is issued"
    )]
    Wait(Wait),
    #[command(about = "Remove a host, with its records and the certificate issued for it alone")]
    Remove(Remove),
}

impl Host {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::Create(command) => command.run(cx).await,
            Self::Get(command) => command.run(cx).await,
            Self::List(command) => command.run(cx).await,
            Self::Update(command) => command.run(cx).await,
            Self::Route(command) => command.run(cx).await,
            Self::Certify(command) => command.run(cx).await,
            Self::Allow(command) => command.run(cx).await,
            Self::ProxyProtocol(command) => command.run(cx).await,
            Self::Wait(command) => command.run(cx).await,
            Self::Remove(command) => command.run(cx).await,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Mode {
    #[value(
        help = "the ingress node ends TLS with the host's certificate and passes each HTTP request on to the machine"
    )]
    Http,
    #[value(
        help = "the ingress node ends TLS with the host's certificate and passes what is inside on to the machine as plain TCP"
    )]
    Tls,
    #[value(
        help = "the ingress node reads the name the caller asks for without ending TLS, and passes the whole connection on; the machine ends TLS itself"
    )]
    Pass,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum OnOff {
    On,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum RecordKind {
    A,
    Aaaa,
    Cname,
    Txt,
    Mx,
    Caa,
}

#[derive(Args, Clone, Debug, Default)]
pub struct Certifying {
    #[arg(
        long,
        help = "show this certificate",
        add = completion::thing(Thing::Certificate)
    )]
    certificate: Option<String>,
    #[arg(
        long,
        help = "have a certificate issued for the name by this issuer",
        add = completion::thing(Thing::Issuer)
    )]
    issuer: Option<String>,
}

pub enum Certified {
    Certificate(String),
    Issuer(String),
}

impl Certifying {
    fn read(self) -> Result<Option<Certified>, (String, String)> {
        match (self.certificate, self.issuer) {
            (Some(certificate), Some(issuer)) => Err((certificate, issuer)),
            (Some(certificate), None) => Ok(Some(Certified::Certificate(certificate))),
            (None, Some(issuer)) => Ok(Some(Certified::Issuer(issuer))),
            (None, None) => Ok(None),
        }
    }
}

#[derive(Args)]
pub struct Create {
    #[arg(
        help = "the name in DNS, such as app.example.com, or a wildcard one level deep, such as *.preview.example.com"
    )]
    hostname: String,
    #[arg(
        value_parser = words::host_target,
        add = completion::host_target(),
        help = "the machine's port it reaches, MACHINE:PORT"
    )]
    to: HostTarget,
    #[command(flatten)]
    describe: Describe,
    #[command(flatten)]
    certifying: Certifying,
    #[arg(long, help = "http, tls or pass; http unless given")]
    mode: Option<Mode>,
    #[arg(
        long,
        value_parser = words::block,
        help = "let in only callers from these addresses; give it once for each block; everyone, unless given"
    )]
    from: Vec<String>,
    #[arg(
        long,
        help = "start each connection to the machine with the PROXY protocol's header"
    )]
    proxy_protocol: bool,
}

impl Create {
    async fn run(self, cx: &mut Cx) -> Ran {
        let certified = self
            .certifying
            .read()
            .map_err(|_| Failure::invalid("give --certificate or --issuer, not both"))?;
        let _ = (certified, cx);
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Get {
    #[arg(help = "the host", add = completion::thing(Thing::Host))]
    id: String,
}

impl Get {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct List {
    #[command(flatten)]
    filter: Filter,
    #[arg(
        long,
        help = "only those that send to this machine",
        add = completion::thing(Thing::Machine)
    )]
    machine: Option<String>,
    #[arg(
        long,
        help = "only those that show this certificate",
        add = completion::thing(Thing::Certificate)
    )]
    certificate: Option<String>,
}

impl List {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Update {
    #[arg(help = "the host", add = completion::thing(Thing::Host))]
    id: String,
    #[command(flatten)]
    redescribe: Redescribe,
}

impl Update {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Route {
    #[arg(help = "the host", add = completion::thing(Thing::Host))]
    id: String,
    #[arg(
        value_parser = words::host_target,
        add = completion::host_target(),
        help = "the machine's port it reaches from now on, MACHINE:PORT"
    )]
    to: HostTarget,
}

impl Route {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Certify {
    #[arg(help = "the host", add = completion::thing(Thing::Host))]
    id: String,
    #[command(flatten)]
    certifying: Certifying,
}

impl Certify {
    async fn run(self, cx: &mut Cx) -> Ran {
        let Ok(Some(certified)) = self.certifying.read() else {
            return Err(Failure::invalid(
                "give exactly one of --certificate and --issuer",
            ));
        };
        let _ = (certified, cx);
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Allow {
    #[arg(help = "the host", add = completion::thing(Thing::Host))]
    id: String,
    #[arg(
        value_parser = words::block,
        help = "each block of addresses let in; with none, everyone"
    )]
    from: Vec<String>,
}

impl Allow {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct ProxyProtocol {
    #[arg(help = "the host", add = completion::thing(Thing::Host))]
    id: String,
    #[arg(help = "on or off")]
    on: OnOff,
}

impl ProxyProtocol {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Wait {
    #[arg(help = "the host", add = completion::thing(Thing::Host))]
    id: String,
}

impl Wait {
    async fn run(self, cx: &mut Cx) -> Ran {
        cx.out
            .status(Status::Doing, &format!("Waiting for the host {}…", self.id));
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Remove {
    #[arg(help = "the host", add = completion::thing(Thing::Host))]
    id: String,
}

impl Remove {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Subcommand)]
pub enum Zone {
    #[command(about = "Have the cluster answer DNS for a domain and every name under it")]
    Create(ZoneCreate),
    #[command(about = "Show a zone and its records")]
    Get(ZoneGet),
    #[command(about = "List zones")]
    List(ZoneList),
    #[command(about = "Change a zone's name, labels or tags")]
    Update(ZoneUpdate),
    #[command(about = "Set a record of a zone, in place of any of the same name and kind")]
    Set(ZoneSet),
    #[command(about = "Remove a record of a zone")]
    Unset(ZoneUnset),
    #[command(about = "Stop answering DNS for a zone")]
    Remove(ZoneRemove),
}

impl Zone {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::Create(command) => command.run(cx).await,
            Self::Get(command) => command.run(cx).await,
            Self::List(command) => command.run(cx).await,
            Self::Update(command) => command.run(cx).await,
            Self::Set(command) => command.run(cx).await,
            Self::Unset(command) => command.run(cx).await,
            Self::Remove(command) => command.run(cx).await,
        }
    }
}

#[derive(Args)]
pub struct ZoneCreate {
    #[arg(help = "the domain, such as example.com")]
    domain: String,
    #[command(flatten)]
    describe: Describe,
}

impl ZoneCreate {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct ZoneGet {
    #[arg(help = "the zone", add = completion::thing(Thing::Zone))]
    id: String,
}

impl ZoneGet {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct ZoneList {
    #[command(flatten)]
    filter: Filter,
}

impl ZoneList {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct ZoneUpdate {
    #[arg(help = "the zone", add = completion::thing(Thing::Zone))]
    id: String,
    #[command(flatten)]
    redescribe: Redescribe,
}

impl ZoneUpdate {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

const TTL: u64 = 5 * 60;

#[derive(Args)]
pub struct ZoneSet {
    #[arg(help = "the zone", add = completion::thing(Thing::Zone))]
    id: String,
    #[arg(help = "the record's whole name in DNS, such as www.example.com")]
    name: String,
    #[arg(help = "a, aaaa, cname, txt, mx or caa")]
    kind: RecordKind,
    #[arg(help = "each of its values")]
    values: Vec<String>,
    #[arg(
        long,
        value_parser = words::span,
        help = "how long others may keep it; 5m unless given"
    )]
    ttl: Option<u64>,
}

impl ZoneSet {
    async fn run(self, cx: &mut Cx) -> Ran {
        if self.values.is_empty() {
            return Err(Failure::invalid("give at least one value"));
        }
        let ttl = self.ttl.unwrap_or(TTL);
        let _ = (ttl, cx);
        Err(unwired())
    }
}

#[derive(Args)]
pub struct ZoneUnset {
    #[arg(help = "the zone", add = completion::thing(Thing::Zone))]
    id: String,
    #[arg(help = "the record's whole name in DNS")]
    name: String,
    #[arg(help = "a, aaaa, cname, txt, mx or caa")]
    kind: RecordKind,
}

impl ZoneUnset {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct ZoneRemove {
    #[arg(help = "the zone", add = completion::thing(Thing::Zone))]
    id: String,
}

impl ZoneRemove {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

fn unwired() -> Failure {
    Failure::unavailable("not wired to the API yet")
}

pub enum Dns {
    Cluster { zone: String },
    Owner { addresses: Vec<String> },
}

pub struct HostSeen {
    pub id: String,
    pub hostname: String,
    pub name: Option<String>,
    pub mode: String,
    pub to: HostTarget,
    pub certificate: Option<String>,
    pub from: Vec<String>,
    pub proxy_protocol: bool,
    pub dns: Dns,
    pub ready: bool,
    pub labels: BTreeMap<String, String>,
    pub tags: Vec<String>,
}

fn dns(host: &HostSeen) -> String {
    match &host.dns {
        Dns::Cluster { zone } => format!("in the zone {zone}"),
        Dns::Owner { addresses } => format!("pointed by its owner at {}", addresses.join(", ")),
    }
}

pub fn host_item(host: &HostSeen) -> View {
    View::Item(Item {
        fields: vec![
            ("ID", host.id.clone().into()),
            ("Hostname", host.hostname.clone().into()),
            ("Name", host.name.clone().into()),
            ("Mode", host.mode.clone().into()),
            ("To", shown::host_target(&host.to).into()),
            ("Certificate", host.certificate.clone().into()),
            ("From", shown::allowed(&host.from).into()),
            ("PROXY protocol", shown::yes(host.proxy_protocol).into()),
            ("DNS", dns(host).into()),
            ("Ready", shown::yes(host.ready).into()),
            ("Labels", shown::labelled(&host.labels).into()),
            ("Tags", host.tags.clone().into()),
        ],
    })
}

pub fn host_table(hosts: &[HostSeen]) -> View {
    View::Table(Table {
        headings: vec!["ID", "HOSTNAME", "MODE", "TO", "READY", "NAME"],
        rows: hosts
            .iter()
            .map(|host| {
                vec![
                    host.id.clone().into(),
                    host.hostname.clone().into(),
                    host.mode.clone().into(),
                    shown::host_target(&host.to).into(),
                    shown::yes(host.ready).into(),
                    host.name.clone().into(),
                ]
            })
            .collect(),
        empty: "No hosts.",
    })
}

pub fn routed(host: &HostSeen) -> View {
    View::Text(format!(
        "The host {} sends to {}.",
        host.hostname,
        shown::host_target(&host.to)
    ))
}

pub fn certified(host: &HostSeen) -> View {
    View::Text(format!(
        "The host {} shows the certificate {}.",
        host.hostname,
        host.certificate.clone().unwrap_or_default()
    ))
}

pub fn allowed(host: &HostSeen) -> View {
    View::Text(format!(
        "The host {} lets in {}.",
        host.hostname,
        shown::allowed(&host.from)
    ))
}

pub fn proxied(host: &HostSeen) -> View {
    View::Text(if host.proxy_protocol {
        format!(
            "The host {} starts each new connection with the PROXY protocol's header.",
            host.hostname
        )
    } else {
        format!("The host {} sends no PROXY protocol header.", host.hostname)
    })
}

pub fn ready(host: &HostSeen) -> View {
    View::Text(format!("The host {} is ready.", host.hostname))
}

pub fn host_removed(id: &str) -> View {
    View::Text(format!("Removed the host {id}."))
}

pub struct RecordSeen {
    pub name: String,
    pub kind: String,
    pub values: Vec<String>,
    pub ttl: u64,
    pub by: String,
}

pub struct ZoneSeen {
    pub id: String,
    pub domain: String,
    pub name: Option<String>,
    pub name_servers: Vec<String>,
    pub delegated: bool,
    pub records: Vec<RecordSeen>,
    pub labels: BTreeMap<String, String>,
    pub tags: Vec<String>,
}

fn records(zone: &ZoneSeen) -> View {
    View::Table(Table {
        headings: vec!["NAME", "KIND", "VALUES", "TTL", "BY"],
        rows: zone
            .records
            .iter()
            .map(|record| {
                vec![
                    record.name.clone().into(),
                    record.kind.clone().into(),
                    record.values.clone().into(),
                    shown::span(record.ttl).into(),
                    record.by.clone().into(),
                ]
            })
            .collect(),
        empty: "No records.",
    })
}

pub fn zone_item(zone: &ZoneSeen) -> View {
    View::Column(vec![
        View::Item(Item {
            fields: vec![
                ("ID", zone.id.clone().into()),
                ("Domain", zone.domain.clone().into()),
                ("Name", zone.name.clone().into()),
                ("Name servers", zone.name_servers.clone().into()),
                ("Delegated", shown::yes(zone.delegated).into()),
                ("Labels", shown::labelled(&zone.labels).into()),
                ("Tags", zone.tags.clone().into()),
            ],
        }),
        records(zone),
    ])
}

pub fn zone_table(zones: &[ZoneSeen]) -> View {
    View::Table(Table {
        headings: vec!["ID", "DOMAIN", "DELEGATED", "RECORDS", "NAME"],
        rows: zones
            .iter()
            .map(|zone| {
                vec![
                    zone.id.clone().into(),
                    zone.domain.clone().into(),
                    shown::yes(zone.delegated).into(),
                    zone.records.len().to_string().into(),
                    zone.name.clone().into(),
                ]
            })
            .collect(),
        empty: "No zones.",
    })
}

pub fn records_count(zone: &ZoneSeen) -> View {
    View::Text(format!(
        "The zone {} has {} records.",
        zone.domain,
        zone.records.len()
    ))
}

pub fn zone_removed(id: &str) -> View {
    View::Text(format!("Removed the zone {id}."))
}
