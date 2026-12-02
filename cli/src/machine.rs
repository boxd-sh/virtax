use std::io::{IsTerminal, Write as _};

use clap::{Args, Subcommand, ValueEnum};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use virtax_client::api::machine as api;
use virtax_cluster::proto::{Doing, LastCalledOff, Placed, Wanted, placed};
use virtax_machine::proto::{self as model, Phase as ProtoPhase, device, egress};

use crate::Ran;
use crate::arrive;
use crate::cluster::interruptible;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::Failure;
use crate::files::Fs;
use crate::inside::{self, Call, Env, Exec, GuestServices, INTERRUPTED, Logs, Raw, Tunnel};
use crate::json;
use crate::making::{self, Kind, Making};
use crate::out::{Item, Shown, Status, Table, View};
use crate::shown;
use crate::words::{
    self, Action, Describe, Filter, Inner, Ports, Protocol, Redescribe, Rule, Services,
};

#[derive(Subcommand)]
pub enum Machine {
    #[command(about = "Create a machine and start it")]
    Create(Box<Create>),
    #[command(about = "Show a machine")]
    Get(Id),
    #[command(about = "List machines")]
    List(List),
    #[command(about = "Change a machine's name, labels or tags")]
    Update(Update),
    #[command(about = "Remove a stopped or hibernated machine; its disks stay")]
    Remove(Id),
    #[command(about = "Start a stopped machine")]
    Start(Lifecycled),
    #[command(about = "Stop a machine: it loses its memory and keeps its disks")]
    Stop(Stop),
    #[command(about = "Pause a running machine, keeping its memory")]
    Pause(Lifecycled),
    #[command(about = "Resume a paused machine")]
    Resume(Lifecycled),
    #[command(
        about = "Hibernate a running or paused machine: its memory is put away and it stops using a worker"
    )]
    Hibernate(Lifecycled),
    #[command(about = "Wake a hibernated machine where it left off")]
    Wake(Lifecycled),
    #[command(about = "Capture a point: the machine's memory and disks at one instant")]
    Capture(Capture),
    #[command(about = "Move a running machine to another worker without stopping it")]
    Move(Move),
    #[command(about = "Change how many processors and how much memory a running machine has")]
    Resize(Resize),
    #[command(about = "Give a machine one more disk or net")]
    Plug(Plug),
    #[command(about = "Take a disk or a net away from a machine; the disk stays")]
    Unplug(Unplug),
    #[command(about = "Say what a machine may send to the outside through one of its nets")]
    Egress(Egress),
    #[command(
        about = "Say the names other machines on the same network find one of a machine's nets by"
    )]
    Names(Names),
    #[command(about = "Connect to a running machine's serial port")]
    Console(Id),
    #[command(about = "Run a command inside a running machine")]
    Exec(Exec),
    #[command(about = "Show what a machine's command has written")]
    Logs(Logs),
    #[command(about = "Connect to a port inside a machine, over its own channel, without a net")]
    Tunnel(Tunnel),
    #[command(
        about = "The files inside a running machine, as the machine's user sees them",
        subcommand
    )]
    Fs(Fs),
    #[command(about = "Call an operation of a guest service the machine has")]
    Call(Call),
    #[command(
        about = "Set a machine's variables and secret files; what starts from then on gets them"
    )]
    Env(Env),
    #[command(about = "Set the guest services a machine has, each with its config")]
    Services(GuestServices),
}

#[derive(Clone, Copy, Debug)]
enum Lifecycle {
    Start,
    Pause,
    Resume,
    Hibernate,
    Wake,
}

impl Machine {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::Create(command) => command.run(cx).await,
            Self::Get(id) => get(id, cx).await,
            Self::List(command) => command.run(cx).await,
            Self::Update(command) => command.run(cx).await,
            Self::Remove(id) => remove(id, cx).await,
            Self::Start(id) => lifecycle(Lifecycle::Start, id, cx).await,
            Self::Stop(command) => command.run(cx).await,
            Self::Pause(id) => lifecycle(Lifecycle::Pause, id, cx).await,
            Self::Resume(id) => lifecycle(Lifecycle::Resume, id, cx).await,
            Self::Hibernate(id) => lifecycle(Lifecycle::Hibernate, id, cx).await,
            Self::Wake(id) => lifecycle(Lifecycle::Wake, id, cx).await,
            Self::Capture(command) => command.run(cx).await,
            Self::Move(command) => command.run(cx).await,
            Self::Resize(command) => command.run(cx).await,
            Self::Plug(command) => command.run(cx).await,
            Self::Unplug(command) => command.run(cx).await,
            Self::Egress(command) => command.run(cx).await,
            Self::Names(command) => command.run(cx).await,
            Self::Console(id) => console(id, cx).await,
            Self::Exec(command) => command.run(cx).await,
            Self::Logs(command) => command.run(cx).await,
            Self::Tunnel(command) => command.run(cx).await,
            Self::Fs(command) => command.run(cx).await,
            Self::Call(command) => command.run(cx).await,
            Self::Env(command) => command.run(cx).await,
            Self::Services(command) => command.run(cx).await,
        }
    }
}

const PLACED: &str = "virtax.cluster.Placed";
const WANTED: &str = "virtax.cluster.Wanted";

pub fn phase_word(phase: ProtoPhase) -> &'static str {
    match phase {
        ProtoPhase::Stopped => "stopped",
        ProtoPhase::Running => "running",
        ProtoPhase::Paused => "paused",
        ProtoPhase::Hibernated => "hibernated",
    }
}

pub fn kind_word(kind: model::Kind) -> &'static str {
    match kind {
        model::Kind::Oci => "oci",
        model::Kind::Efi => "efi",
    }
}

fn when_it_ends_word(when: model::WhenItEnds) -> &'static str {
    match when {
        model::WhenItEnds::Stop => "stop",
        model::WhenItEnds::Restart => "restart",
        model::WhenItEnds::RestartOnFailure => "restart-on-failure",
    }
}

fn phase(machine: &Placed) -> String {
    let (now, wanted) = (machine.phase(), machine.wanted());
    if now == wanted {
        phase_word(now).to_owned()
    } else {
        format!("{} → {}", phase_word(now), phase_word(wanted))
    }
}

fn port(port: u32) -> u16 {
    u16::try_from(port).unwrap_or(u16::MAX)
}

fn rule_word(rule: &model::Rule) -> Rule {
    let action = match rule.action() {
        model::rule::Action::Allow => Action::Allow,
        model::rule::Action::Deny => Action::Deny,
    };
    let protocol = rule.protocol.map(|_| match rule.protocol() {
        model::rule::Protocol::Tcp => Protocol::Tcp,
        model::rule::Protocol::Udp => Protocol::Udp,
        model::rule::Protocol::Icmp => Protocol::Icmp,
    });
    let ports = rule
        .ports
        .iter()
        .filter_map(|ports| ports.port_or_range.as_ref())
        .map(|ports| match ports {
            model::port_or_range::PortOrRange::Port(one) => Ports::One(port(*one)),
            model::port_or_range::PortOrRange::Ports(span) => {
                Ports::Span(port(span.from), port(span.to))
            }
        })
        .collect();
    Rule {
        action,
        block: rule.to.clone(),
        protocol,
        ports,
    }
}

pub fn egress_shown(egress: Option<&model::Egress>) -> String {
    let shown = match egress.and_then(|egress| egress.egress.as_ref()) {
        None | Some(egress::Egress::Everything(true)) => shown::Egress::Everything,
        Some(egress::Egress::Everything(false)) => shown::Egress::Nothing,
        Some(egress::Egress::Rules(rules)) => {
            shown::Egress::Rules(rules.rules.iter().map(rule_word).collect())
        }
    };
    shown::egress(&shown)
}

fn devices(machine: &Placed) -> Vec<String> {
    let shape = machine.shape.as_ref();
    shape
        .map(|shape| shape.devices.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|device| device.kind.as_ref())
        .map(|device| match device {
            device::Kind::Block(block) => {
                let mut parts = vec![block.name.as_str(), "block", block.disk.as_str()];
                parts.extend(block.mount_at.as_deref());
                parts
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("  ")
            }
            device::Kind::Net(net) => {
                let out = format!("out: {}", egress_shown(net.egress.as_ref()));
                let names = if net.names.is_empty() {
                    String::new()
                } else {
                    format!("names: {}", net.names.join(", "))
                };
                let mut parts = vec![net.name.as_str(), "net", net.network.as_str()];
                parts.extend(net.address.as_deref());
                parts.push(&out);
                parts.push(&names);
                parts
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("  ")
            }
        })
        .collect()
}

fn device_names(machine: &Placed) -> String {
    machine
        .shape
        .as_ref()
        .map(|shape| shape.devices.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|device| device.kind.as_ref())
        .map(|device| match device {
            device::Kind::Block(block) => block.name.clone(),
            device::Kind::Net(net) => net.name.clone(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn secret_word(secret: Option<&model::SecretRef>) -> String {
    secret.map_or_else(String::new, |secret| {
        shown::secret_word(&words::SecretRef {
            store: secret.store.clone(),
            name: secret.name.clone(),
        })
    })
}

fn variables(environment: &model::Environment) -> Vec<String> {
    let mut env: Vec<_> = environment.env.iter().collect();
    env.sort_by(|one, other| one.0.cmp(other.0));
    env.into_iter()
        .filter_map(|(name, value)| match value.env_value.as_ref()? {
            model::env_value::EnvValue::Value(value) => Some(format!("{name}={value}")),
            model::env_value::EnvValue::Secret(secret) => {
                Some(format!("{name} from {}", secret_word(Some(secret))))
            }
        })
        .collect()
}

fn labelled(labels: &std::collections::HashMap<String, String>) -> Vec<String> {
    shown::labelled(
        &labels
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

fn present(text: String) -> Shown {
    if text.is_empty() {
        Shown::None
    } else {
        Shown::One(text)
    }
}

fn called_off(off: &LastCalledOff) -> String {
    let doing = match off.doing() {
        Doing::Move => "move",
        Doing::Hibernation => "hibernation",
        Doing::Start => "start",
    };
    let at = crate::cluster::moment(off.at.as_ref()).map_or_else(String::new, shown::when);
    format!("{doing}, {at}: {}", off.why)
}

pub fn machine_item(machine: &Placed) -> View {
    let default = model::Shape::default();
    let shape = machine.shape.as_ref().unwrap_or(&default);
    let inside = machine.inside.as_ref();
    let run = inside.and_then(|inside| inside.run.as_ref());
    let environment = inside.and_then(|inside| inside.environment.as_ref());
    let processors = match &shape.most {
        Some(most) => format!("{} of at most {}", shape.cpus, most.cpus),
        None => shape.cpus.to_string(),
    };
    let memory = match &shape.most {
        Some(most) => format!(
            "{} of at most {}",
            shown::bytes(shape.memory),
            shown::bytes(most.memory)
        ),
        None => shown::bytes(shape.memory),
    };
    let command = run.map_or(Shown::None, |run| {
        present(
            run.command
                .iter()
                .chain(&run.args)
                .cloned()
                .collect::<Vec<_>>()
                .join(" "),
        )
    });
    let ended = machine.ended.as_ref().map(|ended| match ended {
        placed::Ended::Code(code) => format!("with code {code}"),
        placed::Ended::Signal(signal) => format!("by signal {signal}"),
    });
    View::Item(Item {
        fields: vec![
            ("ID", machine.id.clone().into()),
            ("Name", present(machine.name.clone())),
            ("Kind", kind_word(shape.kind()).into()),
            ("Phase", phase(machine).into()),
            ("Waiting for", machine.waiting.clone().into()),
            (
                "Called off",
                machine.called_off.as_ref().map(called_off).into(),
            ),
            ("Worker", machine.on.clone().into()),
            ("Moving to", machine.moving.clone().into()),
            ("Processors", processors.into()),
            ("Memory", memory.into()),
            ("Devices", devices(machine).into()),
            ("Command", command),
            ("Workdir", run.and_then(|run| run.workdir.clone()).into()),
            ("User", run.and_then(|run| run.user.clone()).into()),
            (
                "When it ends",
                run.and_then(|run| {
                    run.when_it_ends
                        .map(|_| when_it_ends_word(run.when_it_ends()).to_owned())
                })
                .into(),
            ),
            (
                "Stop signal",
                run.and_then(|run| run.stop_signal.clone()).into(),
            ),
            ("Ended", ended.into()),
            (
                "Variables",
                environment.map(variables).unwrap_or_default().into(),
            ),
            (
                "Variables from",
                environment
                    .map(|environment| environment.env_from.clone())
                    .unwrap_or_default()
                    .into(),
            ),
            (
                "Secret files",
                environment
                    .map(|environment| {
                        environment
                            .files
                            .iter()
                            .map(|file| {
                                format!("{} from {}", file.path, secret_word(file.secret.as_ref()))
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
                    .into(),
            ),
            (
                "Services",
                inside
                    .map(|inside| {
                        inside
                            .services
                            .iter()
                            .map(|used| used.service.clone())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
                    .into(),
            ),
            ("Labels", labelled(&machine.labels).into()),
            ("Tags", machine.tags.clone().into()),
        ],
    })
}

pub fn point_item(point: &model::Point) -> View {
    let default = model::Shape::default();
    let shape = point.shape.as_ref().unwrap_or(&default);
    View::Item(Item {
        fields: vec![
            ("ID", point.id.clone().into()),
            ("Name", present(point.name.clone())),
            ("Machine", point.of.clone().into()),
            ("Ready", shown::yes(point.ready).into()),
            ("Kind", kind_word(shape.kind()).into()),
            ("Processors", shape.cpus.to_string().into()),
            ("Memory", shown::bytes(shape.memory).into()),
            (
                "Disks",
                point
                    .disks
                    .iter()
                    .map(|disk| format!("{}  {}", disk.name, disk.disk))
                    .collect::<Vec<_>>()
                    .into(),
            ),
            ("Labels", labelled(&point.labels).into()),
            ("Tags", point.tags.clone().into()),
        ],
    })
}

fn becomes(doing: &str, wanted: &Wanted) -> View {
    View::Text(format!("{doing} machine {}", wanted.machine))
}

fn placed_answer(cx: &Cx, machine: &Placed, view: View) -> Ran {
    cx.out.answer(json::of(machine, PLACED), view);
    Ok(0)
}

#[derive(Args)]
pub struct Id {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
}

#[derive(Args)]
pub struct Create {
    #[arg(
        help = "the boot disk: for an oci machine a disk made from an image, for an efi machine a disk that holds a system, and with --point a disk of the point",
        add = completion::thing(Thing::Disk)
    )]
    pub disk: String,
    #[arg(
        help = "the arguments for the command, in place of the image's own; put -- before them when one starts with -"
    )]
    pub args: Vec<String>,
    #[command(flatten)]
    pub making: Making,
    #[command(flatten)]
    pub inner: Inner,
    #[command(flatten)]
    pub services: Services,
    #[command(flatten)]
    pub describe: Describe,
    #[command(flatten)]
    pub waits: Waits,
}

impl Create {
    async fn run(self, cx: &mut Cx) -> Ran {
        let start = self
            .making
            .start(&self.disk, &self.args, &self.inner, &self.services)?;
        let request = api::CreateRequest {
            start: Some(start),
            described: Some(making::described(&self.describe)),
            devices: self.making.devices()?,
            on: self.making.on.clone(),
        };
        let out = cx.out;
        let control = cx.control().await?;
        let following = match self.waits.wait {
            true => Some(arrive::follow_all(control).await?),
            false => None,
        };
        let made = control.machine.create(request).await?.into_inner();
        let Some(following) = following else {
            return placed_answer(cx, &made, machine_item(&made));
        };
        let saying = format!("Creating machine {}", made.id);
        let until = arrive::Until::Phase(ProtoPhase::Running);
        match interruptible(following.of(&made.id).until(control, out, &saying, until)).await {
            Some(arrived) => {
                let running = arrived?.0;
                placed_answer(cx, &running, machine_item(&running))
            }
            None => Ok(INTERRUPTED),
        }
    }
}

async fn get(id: Id, cx: &mut Cx) -> Ran {
    let request = api::GetRequest {
        machine: id.machine,
    };
    let machine = cx.control().await?.machine.get(request).await?.into_inner();
    placed_answer(cx, &machine, machine_item(&machine))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Phase {
    Stopped,
    Running,
    Paused,
    Hibernated,
}

impl Phase {
    fn proto(self) -> ProtoPhase {
        match self {
            Self::Stopped => ProtoPhase::Stopped,
            Self::Running => ProtoPhase::Running,
            Self::Paused => ProtoPhase::Paused,
            Self::Hibernated => ProtoPhase::Hibernated,
        }
    }
}

#[derive(Args)]
pub struct List {
    #[command(flatten)]
    pub filter: Filter,
    #[arg(long, help = "only those on this worker", add = completion::thing(Thing::Node))]
    pub on: Option<String>,
    #[arg(
        long,
        value_enum,
        help = "only those in this phase: stopped, running, paused or hibernated"
    )]
    pub phase: Option<Phase>,
    #[arg(long, value_enum, help = "only those of this kind: oci or efi")]
    pub kind: Option<Kind>,
    #[arg(long, help = "only those with a net on this network", add = completion::thing(Thing::Network))]
    pub network: Option<String>,
    #[arg(long, help = "only those that have this disk", add = completion::thing(Thing::Disk))]
    pub disk: Option<String>,
}

pub fn machine_table(machines: &[Placed]) -> View {
    let rows = machines
        .iter()
        .map(|machine| {
            let shape = machine.shape.clone().unwrap_or_default();
            vec![
                machine.id.clone().into(),
                present(machine.name.clone()),
                kind_word(shape.kind()).into(),
                phase(machine).into(),
                shape.cpus.to_string().into(),
                shown::bytes(shape.memory).into(),
                machine.on.clone().into(),
            ]
        })
        .collect();
    View::Table(Table {
        headings: vec!["ID", "NAME", "KIND", "PHASE", "CPUS", "MEMORY", "WORKER"],
        rows,
        empty: "No machines.",
    })
}

impl List {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::ListRequest {
            on: self.on,
            phase: self.phase.map(|phase| phase.proto().into()),
            kind: self.kind.map(|kind| making::kind(kind).into()),
            network: self.network,
            disk: self.disk,
            matching: Some(making::matching(&self.filter)),
        };
        let answer = cx
            .control()
            .await?
            .machine
            .list(request)
            .await?
            .into_inner();
        cx.out.answer(
            json::of(&answer, "virtax.control.machine.ListAnswer"),
            machine_table(&answer.machines),
        );
        Ok(0)
    }
}

#[derive(Args)]
pub struct Update {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[command(flatten)]
    pub redescribe: Redescribe,
}

impl Update {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::UpdateRequest {
            machine: self.machine,
            described: Some(making::redescribed(&self.redescribe)),
        };
        let machine = cx
            .control()
            .await?
            .machine
            .update(request)
            .await?
            .into_inner();
        placed_answer(cx, &machine, machine_item(&machine))
    }
}

async fn remove(id: Id, cx: &mut Cx) -> Ran {
    let request = api::RemoveRequest {
        machine: id.machine,
    };
    let answer = cx
        .control()
        .await?
        .machine
        .remove(request)
        .await?
        .into_inner();
    let view = View::Text(format!("Removed the machine {}.", answer.removed));
    cx.out.answer(
        json::of(&answer, "virtax.control.machine.RemoveAnswer"),
        view,
    );
    Ok(0)
}

fn wanted_answer(cx: &Cx, doing: &str, wanted: &Wanted) -> Ran {
    cx.out
        .answer(json::of(wanted, WANTED), becomes(doing, wanted));
    Ok(0)
}

#[derive(Args)]
pub struct Waits {
    #[arg(long, help = "wait until it is done")]
    pub wait: bool,
}

#[derive(Args)]
pub struct Lifecycled {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[command(flatten)]
    pub waits: Waits,
}

async fn lifecycle(lifecycle: Lifecycle, id: Lifecycled, cx: &mut Cx) -> Ran {
    let machine = id.machine;
    let control = cx.control().await?;
    let following = match id.waits.wait {
        true => Some(arrive::follow(control, &machine).await?),
        false => None,
    };
    let client = &mut control.machine;
    let (doing, wanted) = match lifecycle {
        Lifecycle::Start => (
            "Starting",
            client.start(api::StartRequest { machine }).await,
        ),
        Lifecycle::Pause => ("Pausing", client.pause(api::PauseRequest { machine }).await),
        Lifecycle::Resume => (
            "Resuming",
            client.resume(api::ResumeRequest { machine }).await,
        ),
        Lifecycle::Hibernate => (
            "Hibernating",
            client.hibernate(api::HibernateRequest { machine }).await,
        ),
        Lifecycle::Wake => ("Waking", client.wake(api::WakeRequest { machine }).await),
    };
    let wanted = wanted?.into_inner();
    match following {
        Some(following) => waited(cx, following, doing, &wanted).await,
        None => wanted_answer(cx, doing, &wanted),
    }
}

async fn waited(cx: &mut Cx, following: arrive::Following, doing: &str, wanted: &Wanted) -> Ran {
    let out = cx.out;
    let control = cx.control().await?;
    let saying = format!("{doing} machine {}", wanted.machine);
    let until = arrive::Until::Phase(wanted.wanted());
    match interruptible(following.until(control, out, &saying, until)).await {
        Some(arrived) => {
            let arrived = arrived?;
            out.answer(arrived.json(), arrived.phase_view());
            Ok(0)
        }
        None => Ok(INTERRUPTED),
    }
}

#[derive(Args)]
pub struct Stop {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(long, help = "end it at once, without asking it to shut down")]
    pub force: bool,
    #[arg(
        long,
        value_parser = words::span,
        help = "how long it has to shut down before it is ended; 10s unless given"
    )]
    pub grace: Option<u64>,
    #[command(flatten)]
    pub waits: Waits,
}

impl Stop {
    async fn run(self, cx: &mut Cx) -> Ran {
        let control = cx.control().await?;
        let following = match self.waits.wait {
            true => Some(arrive::follow(control, &self.machine).await?),
            false => None,
        };
        let request = api::StopRequest {
            machine: self.machine,
            force: self.force.then_some(true),
            grace: self.grace,
        };
        let wanted = control.machine.stop(request).await?.into_inner();
        match following {
            Some(following) => waited(cx, following, "Stopping", &wanted).await,
            None => wanted_answer(cx, "Stopping", &wanted),
        }
    }
}

#[derive(Args)]
pub struct Capture {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[command(flatten)]
    pub describe: Describe,
}

impl Capture {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::CaptureRequest {
            machine: self.machine,
            described: Some(making::described(&self.describe)),
        };
        let point = cx
            .control()
            .await?
            .machine
            .capture(request)
            .await?
            .into_inner();
        cx.out
            .answer(json::of(&point, "virtax.machine.Point"), point_item(&point));
        Ok(0)
    }
}

#[derive(Args)]
pub struct Move {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(
        long,
        help = "the worker; the one the cluster picks, unless given",
        add = completion::thing(Thing::Node)
    )]
    pub to: Option<String>,
    #[command(flatten)]
    pub waits: Waits,
}

impl Move {
    async fn run(self, cx: &mut Cx) -> Ran {
        let out = cx.out;
        let control = cx.control().await?;
        let following = match self.waits.wait {
            true => Some(arrive::follow(control, &self.machine).await?),
            false => None,
        };
        let request = api::MoveRequest {
            machine: self.machine,
            to: self.to,
        };
        let machine = control.machine.r#move(request).await?.into_inner();
        let Some(following) = following else {
            let view = View::Text(format!("The machine {} is moving.", machine.id));
            return placed_answer(cx, &machine, view);
        };
        let saying = format!("Moving machine {}", machine.id);
        match interruptible(following.until(control, out, &saying, arrive::Until::Moved)).await {
            Some(arrived) => {
                let arrived = arrived?;
                out.answer(arrived.json(), arrived.on_view());
                Ok(0)
            }
            None => Ok(INTERRUPTED),
        }
    }
}

#[derive(Args)]
pub struct Resize {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(long, help = "how many processors")]
    pub cpus: Option<u32>,
    #[arg(long, value_parser = words::size, help = "how much memory, such as 4G")]
    pub memory: Option<u64>,
}

impl Resize {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::ResizeRequest {
            machine: self.machine,
            cpus: self.cpus,
            memory: self.memory,
        };
        let machine = cx
            .control()
            .await?
            .machine
            .resize(request)
            .await?
            .into_inner();
        let shape = machine.shape.clone().unwrap_or_default();
        let view = View::Text(format!(
            "The machine {} has {} and {} of memory.",
            machine.id,
            shown::processors(u64::from(shape.cpus)),
            shown::bytes(shape.memory)
        ));
        placed_answer(cx, &machine, view)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum DeviceKind {
    #[value(help = "a disk")]
    Block,
    #[value(help = "a net")]
    Net,
}

#[derive(Args)]
pub struct Plug {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(value_enum, help = "block, for a disk, or net")]
    pub kind: DeviceKind,
    #[arg(help = "the name the machine knows the device by, such as data or eth1")]
    pub name: String,
    #[arg(help = "the disk, for a block, or the network, for a net")]
    pub thing: String,
    #[arg(
        long,
        help = "for a block of an oci machine: where to mount the disk's file system inside"
    )]
    pub mount: Option<String>,
    #[arg(
        long,
        help = "for a net: the address it has; one is picked, unless given"
    )]
    pub address: Option<String>,
    #[arg(
        long = "known-as",
        value_name = "NAME",
        help = "for a net: a name other machines on the same network find it by; give it once for each"
    )]
    pub known_as: Vec<String>,
}

fn has_devices(machine: &Placed) -> View {
    View::Text(format!(
        "The machine {} has {}.",
        machine.id,
        device_names(machine)
    ))
}

impl Plug {
    async fn run(self, cx: &mut Cx) -> Ran {
        let device = match self.kind {
            DeviceKind::Block if !self.known_as.is_empty() => {
                return Err(Failure::invalid("--known-as is for a net"));
            }
            DeviceKind::Block => making::block(&words::BlockDevice {
                name: self.name,
                disk: self.thing,
                mount_at: self.mount,
            }),
            DeviceKind::Net => model::Device {
                kind: Some(device::Kind::Net(model::NetDevice {
                    name: self.name,
                    network: self.thing,
                    address: self.address,
                    egress: None,
                    names: self.known_as,
                })),
            },
        };
        let request = api::PlugRequest {
            machine: self.machine,
            device: Some(device),
        };
        let machine = cx
            .control()
            .await?
            .machine
            .plug(request)
            .await?
            .into_inner();
        placed_answer(cx, &machine, has_devices(&machine))
    }
}

#[derive(Args)]
pub struct Unplug {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the device's name", add = completion::device_name())]
    pub name: String,
}

impl Unplug {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::UnplugRequest {
            machine: self.machine,
            name: self.name,
        };
        let machine = cx
            .control()
            .await?
            .machine
            .unplug(request)
            .await?
            .into_inner();
        placed_answer(cx, &machine, has_devices(&machine))
    }
}

#[derive(Args)]
pub struct Egress {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the net", add = completion::device_name())]
    pub net: String,
    #[arg(long, help = "let everything out")]
    pub all: bool,
    #[arg(long, help = "let nothing out")]
    pub none: bool,
    #[arg(
        long,
        value_parser = words::rule,
        help = "a rule; give it once for each, in the order they are tried. What no rule matches is let out"
    )]
    pub rule: Vec<Rule>,
}

impl Egress {
    fn egress(&self) -> Result<model::Egress, Failure> {
        let egress = match (self.all, self.none, self.rule.is_empty()) {
            (true, false, true) => egress::Egress::Everything(true),
            (false, true, true) => egress::Egress::Everything(false),
            (false, false, false) => egress::Egress::Rules(model::Rules {
                rules: self.rule.iter().map(making::rule).collect(),
            }),
            _ => {
                return Err(Failure::invalid(
                    "give exactly one of --all, --none and --rule",
                ));
            }
        };
        Ok(model::Egress {
            egress: Some(egress),
        })
    }

    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::EgressRequest {
            egress: Some(self.egress()?),
            machine: self.machine,
            net: self.net,
        };
        let machine = cx
            .control()
            .await?
            .machine
            .egress(request)
            .await?
            .into_inner();
        let nets = machine
            .shape
            .as_ref()
            .map(|shape| shape.devices.as_slice())
            .unwrap_or_default()
            .iter()
            .filter_map(|device| match device.kind.as_ref()? {
                device::Kind::Net(net) => Some(format!(
                    "{}: {}",
                    net.name,
                    egress_shown(net.egress.as_ref())
                )),
                device::Kind::Block(_) => None,
            })
            .collect::<Vec<_>>()
            .join("; ");
        let view = View::Text(format!(
            "What the machine {} may send out: {nets}",
            machine.id
        ));
        placed_answer(cx, &machine, view)
    }
}

#[derive(Args)]
pub struct Names {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the net", add = completion::device_name())]
    pub net: String,
    #[arg(help = "each name, whole, as it is to be asked for; with none, the net has none")]
    pub names: Vec<String>,
}

pub fn names_view(machine: &Placed) -> View {
    let nets = machine
        .shape
        .as_ref()
        .map(|shape| shape.devices.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|device| match device.kind.as_ref()? {
            device::Kind::Net(net) if !net.names.is_empty() => {
                Some(format!("{}: {}", net.name, net.names.join(", ")))
            }
            device::Kind::Net(_) | device::Kind::Block(_) => None,
        })
        .collect::<Vec<_>>();
    View::Text(if nets.is_empty() {
        format!("The machine {} has no names.", machine.id)
    } else {
        format!(
            "The names of the machine {}: {}",
            machine.id,
            nets.join("; ")
        )
    })
}

impl Names {
    async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::NamesRequest {
            machine: self.machine,
            net: self.net,
            names: self.names,
        };
        let machine = cx
            .control()
            .await?
            .machine
            .names(request)
            .await?
            .into_inner();
        let view = names_view(&machine);
        placed_answer(cx, &machine, view)
    }
}

const LEAVE: u8 = 0x1d;
const DELIVERED_WITHIN: std::time::Duration = std::time::Duration::from_secs(1);

fn typed(bytes: Vec<u8>) -> api::ConsoleRequest {
    api::ConsoleRequest {
        request: Some(api::console_request::Request::Typed(api::Chunk { bytes })),
    }
}

async fn console(id: Id, cx: &mut Cx) -> Ran {
    let (sender, receiver) = mpsc::channel(16);
    let start = api::ConsoleRequest {
        request: Some(api::console_request::Request::Machine(id.machine.clone())),
    };
    sender
        .send(start)
        .await
        .map_err(|_| Failure::unavailable("the console cannot be reached"))?;
    let mut answers = cx
        .control()
        .await?
        .machine
        .console(ReceiverStream::new(receiver))
        .await?
        .into_inner();
    let terminal = std::io::stdin().is_terminal();
    let mut interrupt = signal(SignalKind::interrupt())
        .map_err(|_| Failure::unavailable("vx cannot be interrupted"))?;
    if terminal {
        cx.out.status(
            Status::Doing,
            "Connected to the console of the machine; press Ctrl-] to leave",
        );
    }
    let raw = if terminal { Some(Raw::enter()?) } else { None };
    let mut keys = inside::stdin();
    let mut typing = true;
    loop {
        tokio::select! {
            key = keys.recv(), if typing => match key {
                Some(bytes) => {
                    let left = terminal.then(|| bytes.iter().position(|byte| *byte == LEAVE)).flatten();
                    let before = left.map_or(bytes.as_slice(), |at| bytes.get(..at).unwrap_or_default());
                    if !before.is_empty() {
                        let _ = sender.send(typed(before.to_vec())).await;
                    }
                    if left.is_some() {
                        drop(raw);
                        drop(sender);
                        let _ = tokio::time::timeout(DELIVERED_WITHIN, async {
                            while let Ok(Some(_)) = answers.message().await {}
                        })
                        .await;
                        return Ok(0);
                    }
                }
                None => typing = false,
            },
            answer = answers.message() => match answer {
                Ok(Some(chunk)) => {
                    if cx.out.json {
                        cx.out.item(json::of(&chunk, "virtax.control.machine.Chunk"), View::Nothing);
                    } else {
                        cx.out.bytes(&chunk.bytes);
                    }
                }
                Ok(None) => {
                    drop(raw);
                    if terminal {
                        let mut stderr = std::io::stderr();
                        let _ = stderr.write_all(b"\r\n");
                    }
                    cx.out.status(Status::Done, &format!("The machine {} stopped, or its serial port closed", id.machine));
                    return Ok(0);
                }
                Err(status) => {
                    drop(raw);
                    return Err(status.into());
                }
            },
            _ = interrupt.recv() => {
                drop(raw);
                return Ok(INTERRUPTED);
            }
        }
    }
}
