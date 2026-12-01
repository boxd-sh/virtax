#![expect(dead_code, reason = "the calls are wired once the control API lands")]

use clap::{Args, Subcommand, ValueEnum};

use crate::Ran;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::Failure;
use crate::files::Fs;
use crate::inside::{self, Call, Env, Exec, GuestServices, Logs, Tunnel, unwired};
use crate::making::{self, IdleFlags, Kind, Making};
use crate::words::{self, Describe, Filter, Inner, Redescribe, Rule, Services};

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
    Start(Id),
    #[command(about = "Stop a machine: it loses its memory and keeps its disks")]
    Stop(Stop),
    #[command(about = "Pause a running machine, keeping its memory")]
    Pause(Id),
    #[command(about = "Resume a paused machine")]
    Resume(Id),
    #[command(
        about = "Hibernate a running or paused machine: its memory is put away and it stops using a worker"
    )]
    Hibernate(Id),
    #[command(about = "Wake a hibernated machine where it left off")]
    Wake(Id),
    #[command(
        about = "Say what happens to a machine by itself when it is idle; with no flags, nothing"
    )]
    Idle(Idle),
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
            Self::Idle(command) => command.run(cx).await,
            Self::Capture(command) => command.run(cx).await,
            Self::Move(command) => command.run(cx).await,
            Self::Resize(command) => command.run(cx).await,
            Self::Plug(command) => command.run(cx).await,
            Self::Unplug(command) => command.run(cx).await,
            Self::Egress(command) => command.run(cx).await,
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
}

impl Create {
    async fn run(self, cx: &mut Cx) -> Ran {
        let start = self
            .making
            .start(&self.disk, &self.args, &self.inner, &self.services)?;
        let environment = making::environment(&self.inner)?;
        let services = making::services(&self.making.service, &self.services)?;
        let _ = (start, environment, services, cx);
        Err(unwired())
    }
}

async fn get(id: Id, cx: &mut Cx) -> Ran {
    let _ = (id, cx);
    Err(unwired())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Phase {
    Stopped,
    Running,
    Paused,
    Hibernated,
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

impl List {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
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
        let _ = cx;
        Err(unwired())
    }
}

async fn remove(id: Id, cx: &mut Cx) -> Ran {
    let _ = (id, cx);
    Err(unwired())
}

async fn lifecycle(lifecycle: Lifecycle, id: Id, cx: &mut Cx) -> Ran {
    let _ = (lifecycle, id, cx);
    Err(unwired())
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
}

impl Stop {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Idle {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[command(flatten)]
    pub idle: IdleFlags,
}

impl Idle {
    async fn run(self, cx: &mut Cx) -> Ran {
        let idle = making::idle_of(&self.idle);
        let _ = (idle, cx);
        Err(unwired())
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
        let _ = cx;
        Err(unwired())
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
}

impl Move {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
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
        let _ = cx;
        Err(unwired())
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
}

impl Plug {
    async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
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
        let _ = cx;
        Err(unwired())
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

pub enum Rules {
    All,
    None,
    These(Vec<Rule>),
}

impl Egress {
    fn rules(&self) -> Result<Rules, Failure> {
        match (self.all, self.none, self.rule.is_empty()) {
            (true, false, true) => Ok(Rules::All),
            (false, true, true) => Ok(Rules::None),
            (false, false, false) => Ok(Rules::These(self.rule.clone())),
            _ => Err(Failure::invalid(
                "give exactly one of --all, --none and --rule",
            )),
        }
    }

    async fn run(self, cx: &mut Cx) -> Ran {
        let rules = self.rules()?;
        let _ = (rules, cx);
        Err(unwired())
    }
}

async fn console(id: Id, cx: &mut Cx) -> Ran {
    let _ = (id, cx, inside::window);
    Err(unwired())
}
