use std::collections::BTreeMap;

use clap::{Args, Subcommand, ValueEnum};

use virtax_cluster::proto as cluster;
use virtax_control_api::{host as api, zone as zones};

use crate::Ran;
use crate::about;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::Failure;
use crate::json;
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
        let request = api::CreateRequest {
            hostname: self.hostname,
            mode: self.mode.map(|mode| mode_of(mode).into()),
            to: Some(host_target(&self.to)),
            certificate: certified.map(choice),
            from: about::blocks(self.from),
            proxy_protocol: self.proxy_protocol.then_some(true),
            described: Some(about::described(&self.describe)),
        };
        let control = cx.control().await?;
        let host = control.host.create(request).await?.into_inner();
        cx.out
            .answer(json::of(&host, HOST), host_item(&host_seen(&host)));
        Ok(0)
    }
}

#[derive(Args)]
pub struct Get {
    #[arg(help = "the host", add = completion::thing(Thing::Host))]
    id: String,
}

impl Get {
    async fn run(self, cx: &mut Cx) -> Ran {
        let control = cx.control().await?;
        let host = control
            .host
            .get(api::GetRequest { host: self.id })
            .await?
            .into_inner();
        cx.out
            .answer(json::of(&host, HOST), host_item(&host_seen(&host)));
        Ok(0)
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
        let request = api::ListRequest {
            machine: self.machine,
            certificate: self.certificate,
            matching: Some(about::matching(&self.filter)),
        };
        let control = cx.control().await?;
        let answer = control.host.list(request).await?.into_inner();
        let seen: Vec<HostSeen> = answer.hosts.iter().map(host_seen).collect();
        cx.out.answer(
            json::of(&answer, "virtax.control.host.ListAnswer"),
            host_table(&seen),
        );
        Ok(0)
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
        let request = api::UpdateRequest {
            host: self.id,
            described: Some(about::redescribed(&self.redescribe)),
        };
        let control = cx.control().await?;
        let host = control.host.update(request).await?.into_inner();
        cx.out
            .answer(json::of(&host, HOST), host_item(&host_seen(&host)));
        Ok(0)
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
        let request = api::PointRequest {
            host: self.id,
            to: Some(host_target(&self.to)),
        };
        let control = cx.control().await?;
        let host = control.host.point(request).await?.into_inner();
        cx.out
            .answer(json::of(&host, HOST), routed(&host_seen(&host)));
        Ok(0)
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
        let Ok(Some(chosen)) = self.certifying.read() else {
            return Err(Failure::invalid(
                "give exactly one of --certificate and --issuer",
            ));
        };
        let request = api::CertifyRequest {
            host: self.id,
            certificate: Some(choice(chosen)),
        };
        let control = cx.control().await?;
        let host = control.host.certify(request).await?.into_inner();
        cx.out
            .answer(json::of(&host, HOST), certified(&host_seen(&host)));
        Ok(0)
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
        let request = api::AllowRequest {
            host: self.id,
            from: about::blocks(self.from),
        };
        let control = cx.control().await?;
        let host = control.host.allow(request).await?.into_inner();
        cx.out
            .answer(json::of(&host, HOST), allowed(&host_seen(&host)));
        Ok(0)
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
        let request = api::ProxyProtocolRequest {
            host: self.id,
            on: self.on == OnOff::On,
        };
        let control = cx.control().await?;
        let host = control.host.proxy_protocol(request).await?.into_inner();
        cx.out
            .answer(json::of(&host, HOST), proxied(&host_seen(&host)));
        Ok(0)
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
        let control = cx.control().await?;
        let request = api::ReadyRequest { host: self.id };
        let hosts = control.host.clone();
        let host = tokio::select! {
            host = crate::again::asked_again(|| { let mut asked = hosts.clone(); let request = request.clone(); async move { asked.ready(request).await } }) => host?,
            _ = tokio::signal::ctrl_c() => return Ok(INTERRUPTED),
        };
        cx.out
            .answer(json::of(&host, HOST), ready(&host_seen(&host)));
        Ok(0)
    }
}

#[derive(Args)]
pub struct Remove {
    #[arg(help = "the host", add = completion::thing(Thing::Host))]
    id: String,
}

impl Remove {
    async fn run(self, cx: &mut Cx) -> Ran {
        let control = cx.control().await?;
        let answer = control
            .host
            .remove(api::RemoveRequest { host: self.id })
            .await?
            .into_inner();
        cx.out.answer(
            json::of(&answer, "virtax.control.host.RemoveAnswer"),
            host_removed(&answer.removed),
        );
        Ok(0)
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
        let request = zones::CreateRequest {
            domain: self.domain,
            described: Some(about::described(&self.describe)),
        };
        let control = cx.control().await?;
        let zone = control.zone.create(request).await?.into_inner();
        cx.out
            .answer(json::of(&zone, ZONE), zone_item(&zone_seen(&zone)));
        Ok(0)
    }
}

#[derive(Args)]
pub struct ZoneGet {
    #[arg(help = "the zone", add = completion::thing(Thing::Zone))]
    id: String,
}

impl ZoneGet {
    async fn run(self, cx: &mut Cx) -> Ran {
        let control = cx.control().await?;
        let zone = control
            .zone
            .get(zones::GetRequest { zone: self.id })
            .await?
            .into_inner();
        cx.out
            .answer(json::of(&zone, ZONE), zone_item(&zone_seen(&zone)));
        Ok(0)
    }
}

#[derive(Args)]
pub struct ZoneList {
    #[command(flatten)]
    filter: Filter,
}

impl ZoneList {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = zones::ListRequest {
            matching: Some(about::matching(&self.filter)),
        };
        let control = cx.control().await?;
        let answer = control.zone.list(request).await?.into_inner();
        let seen: Vec<ZoneSeen> = answer.zones.iter().map(zone_seen).collect();
        cx.out.answer(
            json::of(&answer, "virtax.control.zone.ListAnswer"),
            zone_table(&seen),
        );
        Ok(0)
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
        let request = zones::UpdateRequest {
            zone: self.id,
            described: Some(about::redescribed(&self.redescribe)),
        };
        let control = cx.control().await?;
        let zone = control.zone.update(request).await?.into_inner();
        cx.out
            .answer(json::of(&zone, ZONE), zone_item(&zone_seen(&zone)));
        Ok(0)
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
        let request = zones::SetRequest {
            zone: self.id,
            name: self.name,
            kind: kind_of(self.kind).into(),
            values: self.values,
            ttl: self.ttl.unwrap_or(TTL),
        };
        let control = cx.control().await?;
        let zone = control.zone.set(request).await?.into_inner();
        cx.out
            .answer(json::of(&zone, ZONE), records_count(&zone_seen(&zone)));
        Ok(0)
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
        let request = zones::UnsetRequest {
            zone: self.id,
            name: self.name,
            kind: kind_of(self.kind).into(),
        };
        let control = cx.control().await?;
        let zone = control.zone.unset(request).await?.into_inner();
        cx.out
            .answer(json::of(&zone, ZONE), records_count(&zone_seen(&zone)));
        Ok(0)
    }
}

#[derive(Args)]
pub struct ZoneRemove {
    #[arg(help = "the zone", add = completion::thing(Thing::Zone))]
    id: String,
}

impl ZoneRemove {
    async fn run(self, cx: &mut Cx) -> Ran {
        let control = cx.control().await?;
        let answer = control
            .zone
            .remove(zones::RemoveRequest { zone: self.id })
            .await?
            .into_inner();
        cx.out.answer(
            json::of(&answer, "virtax.control.zone.RemoveAnswer"),
            zone_removed(&answer.removed),
        );
        Ok(0)
    }
}

const HOST: &str = "virtax.cluster.Host";
const ZONE: &str = "virtax.cluster.Zone";
const INTERRUPTED: u8 = 130;

fn mode_of(mode: Mode) -> cluster::Mode {
    match mode {
        Mode::Http => cluster::Mode::Http,
        Mode::Tls => cluster::Mode::Tls,
        Mode::Pass => cluster::Mode::Pass,
    }
}

fn kind_of(kind: RecordKind) -> cluster::RecordKind {
    match kind {
        RecordKind::A => cluster::RecordKind::A,
        RecordKind::Aaaa => cluster::RecordKind::Aaaa,
        RecordKind::Cname => cluster::RecordKind::Cname,
        RecordKind::Txt => cluster::RecordKind::Txt,
        RecordKind::Mx => cluster::RecordKind::Mx,
        RecordKind::Caa => cluster::RecordKind::Caa,
    }
}

fn kind_word(kind: cluster::RecordKind) -> &'static str {
    match kind {
        cluster::RecordKind::A => "a",
        cluster::RecordKind::Aaaa => "aaaa",
        cluster::RecordKind::Cname => "cname",
        cluster::RecordKind::Txt => "txt",
        cluster::RecordKind::Mx => "mx",
        cluster::RecordKind::Caa => "caa",
    }
}

fn choice(certified: Certified) -> api::CertificateChoice {
    use api::certificate_choice::Choice;
    api::CertificateChoice {
        choice: Some(match certified {
            Certified::Certificate(certificate) => Choice::Certificate(certificate),
            Certified::Issuer(issuer) => Choice::Issuer(issuer),
        }),
    }
}

fn host_target(to: &HostTarget) -> cluster::HostTarget {
    cluster::HostTarget {
        machine: to.machine.clone(),
        port: u32::from(to.port),
    }
}

fn host_seen(host: &cluster::Host) -> HostSeen {
    use cluster::host::Dns as By;
    HostSeen {
        id: host.id.clone(),
        hostname: host.hostname.clone(),
        name: about::named(&host.name),
        mode: match host.mode() {
            cluster::Mode::Http => "http",
            cluster::Mode::Tls => "tls",
            cluster::Mode::Pass => "pass",
        }
        .to_owned(),
        to: host.to.as_ref().map_or_else(
            || HostTarget {
                machine: String::new(),
                port: 0,
            },
            |to| HostTarget {
                machine: to.machine.clone(),
                port: about::port(to.port),
            },
        ),
        certificate: host.certificate.clone(),
        from: host.from.clone(),
        proxy_protocol: host.proxy_protocol.unwrap_or(false),
        dns: match &host.dns {
            Some(By::Cluster(by)) => Dns::Cluster {
                zone: by.zone.clone(),
            },
            Some(By::Owner(by)) => Dns::Owner {
                addresses: by.addresses.clone(),
            },
            None => Dns::Owner {
                addresses: Vec::new(),
            },
        },
        ready: host.ready,
        labels: about::sorted(&host.labels),
        tags: host.tags.clone(),
    }
}

fn zone_seen(zone: &cluster::Zone) -> ZoneSeen {
    ZoneSeen {
        id: zone.id.clone(),
        domain: zone.domain.clone(),
        name: about::named(&zone.name),
        name_servers: zone.name_servers.clone(),
        delegated: zone.delegated,
        records: zone
            .records
            .iter()
            .map(|record| RecordSeen {
                name: record.name.clone(),
                kind: kind_word(record.kind()).to_owned(),
                values: record.values.clone(),
                ttl: record.ttl,
                by: match record.by() {
                    cluster::dns_record::By::Cluster => "cluster",
                    cluster::dns_record::By::Caller => "caller",
                }
                .to_owned(),
            })
            .collect(),
        labels: about::sorted(&zone.labels),
        tags: zone.tags.clone(),
    }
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
