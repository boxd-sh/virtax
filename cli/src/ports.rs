use std::collections::BTreeMap;

use clap::{Args, Subcommand, ValueEnum};

use serde_json::json;

use crate::Ran;
use crate::about;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::json::Json;
use crate::machine::answer;
use crate::making::{described, filtered, redescribed};
use crate::out::{Item, Table, View};
use crate::shown;
use crate::words::{self, Describe, Filter, PortTarget, Ports, Redescribe};

#[derive(Subcommand)]
pub enum Range {
    #[command(about = "Show a range of outside addresses, and which node holds each")]
    Get(RangeGet),
    #[command(about = "List the ranges of outside addresses")]
    List(RangeList),
}

impl Range {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::Get(command) => command.run(cx).await,
            Self::List(command) => command.run(cx).await,
        }
    }
}

#[derive(Args)]
pub struct RangeGet {
    #[arg(help = "the range", add = completion::thing(Thing::Range))]
    name: String,
}

impl RangeGet {
    async fn run(self, cx: &mut Cx) -> Ran {
        let range = cx.client().await?.ranges().get(self.name).await?;
        cx.out
            .answer(answer(&range), range_item(&range_seen(&range)));
        Ok(0)
    }
}

#[derive(Args)]
pub struct RangeList {}

impl RangeList {
    async fn run(self, cx: &mut Cx) -> Ran {
        let ranges = cx.client().await?.ranges().list().await?;
        let seen: Vec<RangeSeen> = ranges.iter().map(range_seen).collect();
        cx.out.answer(
            Json::from(json!({ "ranges": answer(&ranges).value() })),
            range_table(&seen),
        );
        Ok(0)
    }
}

#[derive(Subcommand)]
pub enum Port {
    #[command(about = "Take a public port from a range, for what the outside sends to a machine")]
    Allocate(Allocate),
    #[command(about = "Show a public port")]
    Get(Get),
    #[command(about = "List public ports")]
    List(List),
    #[command(about = "Change a public port's name, labels or tags")]
    Update(Update),
    #[command(about = "Send what arrives at a public port somewhere else, or nowhere")]
    Route(Route),
    #[command(about = "Let only callers from some addresses reach a public port, or everyone")]
    Allow(Allow),
    #[command(about = "Give a public port back to its range")]
    Release(Release),
}

impl Port {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::Allocate(command) => command.run(cx).await,
            Self::Get(command) => command.run(cx).await,
            Self::List(command) => command.run(cx).await,
            Self::Update(command) => command.run(cx).await,
            Self::Route(command) => command.run(cx).await,
            Self::Allow(command) => command.run(cx).await,
            Self::Release(command) => command.run(cx).await,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Protocol {
    Tcp,
    Udp,
}

#[derive(Args)]
pub struct Allocate {
    #[arg(value_name = "NAME", help = "the range", add = completion::thing(Thing::Range))]
    range: String,
    #[arg(help = "tcp or udp")]
    protocol: Protocol,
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
        value_parser = words::port_target,
        add = completion::port_target(),
        help = "where what arrives goes, MACHINE:NET:PORT; dropped, unless given"
    )]
    to: Option<PortTarget>,
    #[arg(
        long,
        value_parser = words::block,
        help = "let in only callers from these addresses; give it once for each block; everyone, unless given"
    )]
    from: Vec<String>,
}

impl Allocate {
    async fn run(self, cx: &mut Cx) -> Ran {
        let protocol = match self.protocol {
            Protocol::Tcp => virtax::PortProtocol::Tcp,
            Protocol::Udp => virtax::PortProtocol::Udp,
        };
        let mut allocate = cx.client().await?.ports().allocate(self.range, protocol);
        if let Some(address) = self.address {
            allocate = allocate.address(address);
        }
        if let Some(port) = self.port {
            allocate = allocate.port(match port {
                Ports::One(one) => virtax::Ports::One(one),
                Ports::Span(from, to) => virtax::Ports::Span(from, to),
            });
        }
        if let Some(to) = &self.to {
            allocate = allocate.to(target(to));
        }
        let port = described!(allocate.from(self.from), &self.describe).await?;
        answer_port(cx, &port);
        Ok(0)
    }
}

#[derive(Args)]
pub struct Get {
    #[arg(help = "the port", add = completion::thing(Thing::Port))]
    id: String,
}

impl Get {
    async fn run(self, cx: &mut Cx) -> Ran {
        let port = cx.client().await?.ports().get(self.id).await?;
        answer_port(cx, &port);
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
        help = "only those that send to this machine",
        add = completion::thing(Thing::Machine)
    )]
    machine: Option<String>,
}

impl List {
    async fn run(self, cx: &mut Cx) -> Ran {
        let mut list = filtered!(cx.client().await?.ports().list(), &self.filter);
        if let Some(range) = self.range {
            list = list.range(range);
        }
        if let Some(machine) = self.machine {
            list = list.machine(machine);
        }
        let ports = list.await?;
        let seen: Vec<PortSeen> = ports.iter().map(port_seen).collect();
        cx.out.answer(
            Json::from(json!({ "ports": answer(&ports).value() })),
            port_table(&seen),
        );
        Ok(0)
    }
}

#[derive(Args)]
pub struct Update {
    #[arg(help = "the port", add = completion::thing(Thing::Port))]
    id: String,
    #[command(flatten)]
    redescribe: Redescribe,
}

impl Update {
    async fn run(self, cx: &mut Cx) -> Ran {
        let update = cx.client().await?.port(self.id).update();
        let port = redescribed!(update, &self.redescribe).await?;
        answer_port(cx, &port);
        Ok(0)
    }
}

#[derive(Args)]
pub struct Route {
    #[arg(help = "the port", add = completion::thing(Thing::Port))]
    id: String,
    #[arg(
        long,
        value_parser = words::port_target,
        add = completion::port_target(),
        help = "where it goes from now on, MACHINE:NET:PORT; what arrives is dropped, unless given"
    )]
    to: Option<PortTarget>,
}

impl Route {
    async fn run(self, cx: &mut Cx) -> Ran {
        let to = self.to.as_ref().map(target);
        let port = cx.client().await?.port(self.id).point(to).await?;
        cx.out.answer(answer(&port), routed(&port_seen(&port)));
        Ok(0)
    }
}

#[derive(Args)]
pub struct Allow {
    #[arg(help = "the port", add = completion::thing(Thing::Port))]
    id: String,
    #[arg(
        long,
        value_parser = words::block,
        help = "let in only callers from these addresses; give it once for each block; everyone, unless given"
    )]
    from: Vec<String>,
}

impl Allow {
    async fn run(self, cx: &mut Cx) -> Ran {
        let port = cx.client().await?.port(self.id).allow(self.from).await?;
        cx.out.answer(answer(&port), allowed(&port_seen(&port)));
        Ok(0)
    }
}

#[derive(Args)]
pub struct Release {
    #[arg(help = "the port", add = completion::thing(Thing::Port))]
    id: String,
}

impl Release {
    async fn run(self, cx: &mut Cx) -> Ran {
        let gone = cx.client().await?.port(self.id).release().await?;
        cx.out.answer(
            Json::from(json!({ "released": gone.as_str() })),
            released(gone.as_str()),
        );
        Ok(0)
    }
}

fn answer_port(cx: &Cx, port: &virtax::PublicPort) {
    cx.out.answer(answer(port), port_item(&port_seen(port)));
}

fn target(to: &PortTarget) -> virtax::Target {
    virtax::Target::new(to.machine.clone(), to.net.clone(), to.port)
}

fn range_seen(range: &virtax::Range) -> RangeSeen {
    RangeSeen {
        name: range.name.to_string(),
        used_for: range.used_for.to_string(),
        blocks: range.blocks.clone(),
        given: range
            .only
            .iter()
            .map(|span| match *span {
                virtax::Ports::Span(from, to) => format!("{from}-{to}"),
                virtax::Ports::One(one) => format!("{one}-{one}"),
            })
            .collect(),
        held: range
            .held
            .iter()
            .map(|one| Held {
                address: one.address.clone(),
                by: one.by.to_string(),
            })
            .collect(),
    }
}

fn port_seen(port: &virtax::PublicPort) -> PortSeen {
    PortSeen {
        id: port.id.to_string(),
        name: about::named(&port.name),
        range: port.range.to_string(),
        address: port.address.clone(),
        port: port.port,
        protocol: port.protocol.to_string(),
        to: port.to.as_ref().map(|to| PortTarget {
            machine: to.machine.to_string(),
            net: to.net.clone(),
            port: to.port,
        }),
        from: port.from.clone(),
        labels: port.labels.clone(),
        tags: port.tags.clone(),
    }
}

pub struct Held {
    pub address: String,
    pub by: String,
}

pub struct RangeSeen {
    pub name: String,
    pub used_for: String,
    pub blocks: Vec<String>,
    pub given: Vec<String>,
    pub held: Vec<Held>,
}

pub struct PortSeen {
    pub id: String,
    pub name: Option<String>,
    pub range: String,
    pub address: String,
    pub port: u16,
    pub protocol: String,
    pub to: Option<PortTarget>,
    pub from: Vec<String>,
    pub labels: BTreeMap<String, String>,
    pub tags: Vec<String>,
}

fn held(range: &RangeSeen) -> Vec<String> {
    range
        .held
        .iter()
        .map(|one| format!("{} by {}", one.address, one.by))
        .collect()
}

pub fn range_item(range: &RangeSeen) -> View {
    View::Item(Item {
        fields: vec![
            ("Name", range.name.clone().into()),
            ("Use", range.used_for.clone().into()),
            ("Blocks", range.blocks.clone().into()),
            ("Ports given out", range.given.clone().into()),
            ("Held", held(range).into()),
        ],
    })
}

pub fn range_table(ranges: &[RangeSeen]) -> View {
    View::Table(Table {
        headings: vec!["NAME", "USE", "BLOCKS", "PORTS", "HELD"],
        rows: ranges
            .iter()
            .map(|range| {
                vec![
                    range.name.clone().into(),
                    range.used_for.clone().into(),
                    range.blocks.clone().into(),
                    range.given.clone().into(),
                    range.held.len().to_string().into(),
                ]
            })
            .collect(),
        empty: "No ranges.",
    })
}

fn address(port: &PortSeen) -> String {
    shown::address(&port.address, port.port, &port.protocol)
}

pub fn port_item(port: &PortSeen) -> View {
    let to = port.to.as_ref().map_or_else(
        || "nothing: what arrives is dropped".to_owned(),
        shown::port_target,
    );
    View::Item(Item {
        fields: vec![
            ("ID", port.id.clone().into()),
            ("Name", port.name.clone().into()),
            ("Address", address(port).into()),
            ("Range", port.range.clone().into()),
            ("To", to.into()),
            ("From", shown::allowed(&port.from).into()),
            ("Labels", shown::labelled(&port.labels).into()),
            ("Tags", port.tags.clone().into()),
        ],
    })
}

pub fn port_table(ports: &[PortSeen]) -> View {
    View::Table(Table {
        headings: vec!["ID", "NAME", "ADDRESS", "TO", "FROM"],
        rows: ports
            .iter()
            .map(|port| {
                vec![
                    port.id.clone().into(),
                    port.name.clone().into(),
                    address(port).into(),
                    port.to.as_ref().map(shown::port_target).into(),
                    shown::allowed(&port.from).into(),
                ]
            })
            .collect(),
        empty: "No public ports.",
    })
}

pub fn routed(port: &PortSeen) -> View {
    View::Text(match &port.to {
        Some(to) => format!("The port {} sends to {}.", port.id, shown::port_target(to)),
        None => format!("The port {} drops what arrives.", port.id),
    })
}

pub fn allowed(port: &PortSeen) -> View {
    View::Text(format!(
        "The port {} lets in {}.",
        port.id,
        shown::allowed(&port.from)
    ))
}

pub fn released(id: &str) -> View {
    View::Text(format!("Released the port {id}."))
}

#[cfg(test)]
mod range_tests;
