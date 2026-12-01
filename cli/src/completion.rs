use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use clap::{Args, CommandFactory, ValueEnum};
use clap_complete::engine::{ArgValueCompleter, CompletionCandidate};
use clap_complete::env::{Bash, CompleteEnv, EnvCompleter, Fish, Zsh};
use serde_json::json;

use crate::Ran;
use crate::cx::{Control, Cx};
use crate::failure::Failure;
use crate::out::View;

const VARIABLE: &str = "VX_COMPLETE";
const INDEX: &str = "_CLAP_COMPLETE_INDEX";
const PATIENCE: Duration = Duration::from_secs(1);

static STARTED: OnceLock<Instant> = OnceLock::new();

#[derive(Args)]
#[command(
    long_about = "Print the script that teaches a shell to complete vx\n\n\
                  Turn completion on by having the shell read the script each time it starts:\n  \
                  bash: source <(vx completion bash)\n  \
                  zsh:  source <(vx completion zsh)\n  \
                  fish: vx completion fish | source"
)]
pub struct Completion {
    #[arg(value_enum, help = "bash, zsh or fish")]
    shell: Shell,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Shell {
    Bash,
    Zsh,
    Fish,
}

impl Shell {
    fn completer(self) -> &'static dyn EnvCompleter {
        match self {
            Self::Bash => &Bash,
            Self::Zsh => &Zsh,
            Self::Fish => &Fish,
        }
    }
}

impl Completion {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let script = registration(self.shell)?;
        let shown = script.strip_suffix('\n').unwrap_or(&script).to_owned();
        cx.out.answer(
            json!({ "shell": self.shell.completer().name(), "script": script }),
            View::Text(shown),
        );
        Ok(0)
    }
}

fn registration(shell: Shell) -> Result<String, Failure> {
    let cannot = || Failure::unavailable("vx cannot write the script");
    let mut completer = PathBuf::from(std::env::args_os().next().ok_or_else(cannot)?);
    if completer.components().count() > 1
        && let Ok(here) = std::env::current_dir()
    {
        completer = here.join(completer);
    }
    let command = crate::Vx::command();
    let name = command.get_name();
    let bin = command.get_bin_name().unwrap_or(name);
    let mut script = Vec::new();
    shell
        .completer()
        .write_registration(
            VARIABLE,
            name,
            bin,
            &completer.to_string_lossy(),
            &mut script,
        )
        .map_err(|_| cannot())?;
    String::from_utf8(script).map_err(|_| cannot())
}

pub fn complete() {
    if std::env::var_os(VARIABLE).is_none_or(|shell| shell.is_empty() || shell == "0") {
        return;
    }
    STARTED.get_or_init(Instant::now);
    if Line::read().after_rest() {
        std::process::exit(0);
    }
    let here = std::env::current_dir().ok();
    match CompleteEnv::with_factory(command)
        .var(VARIABLE)
        .try_complete(std::env::args_os(), here.as_deref())
    {
        Ok(true) => std::process::exit(0),
        Ok(false) => {}
        Err(_) => std::process::exit(1),
    }
}

struct Line {
    words: Vec<String>,
    at: usize,
}

impl Line {
    fn read() -> Self {
        let words: Vec<String> = std::env::args_os()
            .skip_while(|word| word != "--")
            .skip(1)
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        let at = std::env::var(INDEX)
            .ok()
            .and_then(|index| index.parse().ok())
            .unwrap_or(words.len().saturating_sub(1));
        Self { words, at }
    }

    fn before(&self) -> impl Iterator<Item = &str> {
        self.words
            .iter()
            .take(self.at)
            .skip(1)
            .map(String::as_str)
    }

    fn after_rest(&self) -> bool {
        self.before().any(|word| word == "--")
    }

    fn first_argument(&self) -> Option<String> {
        let mut root = crate::Vx::command();
        root.build();
        let mut command = &root;
        let mut words = self.before();
        while let Some(word) = words.next() {
            if let Some(flag) = word.strip_prefix("--") {
                let takes_value = !flag.contains('=')
                    && command
                        .get_arguments()
                        .find(|arg| arg.get_long() == Some(flag))
                        .is_some_and(|arg| arg.get_action().takes_values());
                if takes_value {
                    words.next();
                }
            } else if let Some(sub) = command.find_subcommand(word) {
                command = sub;
            } else {
                return Some(word.to_owned());
            }
        }
        None
    }
}

fn command() -> clap::Command {
    quiet(described(crate::Vx::command(), None))
}

fn quiet(mut command: clap::Command) -> clap::Command {
    let flags: Vec<clap::Id> = command
        .get_arguments()
        .filter(|arg| !arg.is_positional())
        .map(|arg| arg.get_id().clone())
        .collect();
    for id in flags {
        command = command.mut_arg(id, |arg| arg.hide(true));
    }
    let subs: Vec<String> = command
        .get_subcommands()
        .map(|sub| sub.get_name().to_owned())
        .collect();
    for name in subs {
        command = command.mut_subcommand(name, quiet);
    }
    command
}

#[derive(Clone, Copy)]
enum About {
    Name,
    Label,
    Tag,
}

impl About {
    fn of(long: &str) -> Option<Self> {
        match long {
            "name" => Some(Self::Name),
            "label" => Some(Self::Label),
            "tag" => Some(Self::Tag),
            _ => None,
        }
    }

    fn completer(self, thing: Thing) -> ArgValueCompleter {
        ArgValueCompleter::new(move |typed: &OsStr| {
            let typed = lossy(typed);
            match self {
                Self::Name => names(thing, &typed),
                Self::Label => labels(thing, &typed),
                Self::Tag => tags(thing, &typed),
            }
        })
    }
}

fn kind_of(group: Option<Thing>, command: &clap::Command) -> Option<Thing> {
    let name = command.get_name();
    if command.has_subcommands() {
        return Thing::named(name).or(group);
    }
    match (group, name) {
        (Some(Thing::Machine), "capture") => Some(Thing::Point),
        (Some(Thing::Gateway), "authorize") => None,
        _ => group,
    }
}

fn described(mut command: clap::Command, kind: Option<Thing>) -> clap::Command {
    if let Some(thing) = kind {
        let flags: Vec<(clap::Id, About)> = command
            .get_arguments()
            .filter(|arg| arg.get::<ArgValueCompleter>().is_none())
            .filter_map(|arg| Some((arg.get_id().clone(), About::of(arg.get_long()?)?)))
            .collect();
        for (id, about) in flags {
            command = command.mut_arg(id, |arg| arg.add(about.completer(thing)));
        }
    }
    let subs: Vec<(String, Option<Thing>)> = command
        .get_subcommands()
        .map(|sub| (sub.get_name().to_owned(), kind_of(kind, sub)))
        .collect();
    for (name, thing) in subs {
        command = command.mut_subcommand(name, |sub| described(sub, thing));
    }
    command
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thing {
    Machine,
    Disk,
    Point,
    Network,
    Port,
    Gateway,
    Host,
    Zone,
    Certificate,
    Store,
    Key,
    Node,
    Range,
    Issuer,
    HostService,
    GuestService,
}

impl Thing {
    const ALL: [Self; 16] = [
        Self::Machine,
        Self::Disk,
        Self::Point,
        Self::Network,
        Self::Port,
        Self::Gateway,
        Self::Host,
        Self::Zone,
        Self::Certificate,
        Self::Store,
        Self::Key,
        Self::Node,
        Self::Range,
        Self::Issuer,
        Self::HostService,
        Self::GuestService,
    ];

    fn word(self) -> &'static str {
        match self {
            Self::Machine => "machine",
            Self::Disk => "disk",
            Self::Point => "point",
            Self::Network => "network",
            Self::Port => "port",
            Self::Gateway => "gateway",
            Self::Host => "host",
            Self::Zone => "zone",
            Self::Certificate => "certificate",
            Self::Store => "store",
            Self::Key => "key",
            Self::Node => "node",
            Self::Range => "range",
            Self::Issuer => "issuer",
            Self::HostService => "host-service",
            Self::GuestService => "guest-service",
        }
    }

    fn named(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|thing| thing.word() == word)
    }
}

struct Known {
    id: String,
    name: Option<String>,
    labels: Vec<(String, String)>,
    tags: Vec<String>,
    beside: String,
}

impl Known {
    fn fits(&self, typed: &str) -> bool {
        self.id.starts_with(typed)
            || self
                .name
                .as_deref()
                .is_some_and(|name| name.contains(typed))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeviceKind {
    Block,
    Net,
}

struct Device {
    name: String,
    kind: DeviceKind,
}

fn lossy(typed: &OsStr) -> String {
    typed.to_string_lossy().into_owned()
}

async fn connect() -> Option<Control> {
    let api = crate::api::api().ok()?;
    let proof = crate::api::proof(&api).ok()?;
    let _ = proof;
    virtax_client::Client::new(&api)
        .ok()
        .map(|client| client.reach())
}

fn ask<T>(question: impl AsyncFnOnce(&mut Control) -> Result<T, Failure>) -> Option<T> {
    let deadline = *STARTED.get_or_init(Instant::now) + PATIENCE;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let answer = runtime.block_on(async {
        tokio::time::timeout_at(deadline.into(), async {
            let mut control = connect().await?;
            question(&mut control).await.ok()
        })
        .await
        .ok()
        .flatten()
    });
    runtime.shutdown_background();
    answer
}

fn known(thing: Thing) -> Vec<Known> {
    ask(async |control: &mut Control| list(thing, control).await).unwrap_or_default()
}

async fn list(thing: Thing, control: &mut Control) -> Result<Vec<Known>, Failure> {
    let _ = (thing, control);
    Err(Failure::unavailable("not wired to the API yet"))
}

async fn secrets_of(store: &str, control: &mut Control) -> Result<Vec<String>, Failure> {
    let _ = (store, control);
    Err(Failure::unavailable("not wired to the API yet"))
}

async fn devices_of(machine: &str, control: &mut Control) -> Result<Vec<Device>, Failure> {
    let _ = (machine, control);
    Err(Failure::unavailable("not wired to the API yet"))
}

fn devices(machine: &str) -> Vec<Device> {
    ask(async |control: &mut Control| devices_of(machine, control).await).unwrap_or_default()
}

fn offered(thing: Thing, typed: &str, before: &str, after: &str) -> Vec<CompletionCandidate> {
    known(thing)
        .into_iter()
        .filter(|known| known.fits(typed))
        .map(|known| {
            CompletionCandidate::new(format!("{before}{}{after}", known.id))
                .help(Some(known.beside.into()))
        })
        .collect()
}

fn plain(words: BTreeSet<String>, typed: &str, before: &str) -> Vec<CompletionCandidate> {
    words
        .into_iter()
        .filter(|word| word.starts_with(typed))
        .map(|word| CompletionCandidate::new(format!("{before}{word}")))
        .collect()
}

fn names(thing: Thing, typed: &str) -> Vec<CompletionCandidate> {
    let names = known(thing)
        .into_iter()
        .filter_map(|known| known.name)
        .collect();
    plain(names, typed, "")
}

fn tags(thing: Thing, typed: &str) -> Vec<CompletionCandidate> {
    let tags = known(thing)
        .into_iter()
        .flat_map(|known| known.tags)
        .collect();
    plain(tags, typed, "")
}

fn labels(thing: Thing, typed: &str) -> Vec<CompletionCandidate> {
    let labels = known(thing).into_iter().flat_map(|known| known.labels);
    match typed.split_once('=') {
        Some((key, value)) => {
            let values = labels
                .filter(|(given, _)| given == key)
                .map(|(_, value)| value)
                .collect();
            plain(values, value, &format!("{key}="))
        }
        None => {
            let keys = labels.map(|(key, _)| format!("{key}=")).collect();
            plain(keys, typed, "")
        }
    }
}

pub fn thing(thing: Thing) -> ArgValueCompleter {
    ArgValueCompleter::new(move |typed: &OsStr| offered(thing, &lossy(typed), "", ""))
}

pub fn secret_word() -> ArgValueCompleter {
    ArgValueCompleter::new(|typed: &OsStr| {
        let typed = lossy(typed);
        match typed.split_once('/') {
            None => offered(Thing::Store, &typed, "", "/"),
            Some((store, name)) => {
                let secrets = ask(async |control: &mut Control| secrets_of(store, control).await)
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                plain(secrets, name, &format!("{store}/"))
            }
        }
    })
}

pub fn port_target() -> ArgValueCompleter {
    ArgValueCompleter::new(|typed: &OsStr| {
        let typed = lossy(typed);
        match typed.split_once(':') {
            None => offered(Thing::Machine, &typed, "", ":"),
            Some((machine, net)) if !net.contains(':') => {
                let nets = devices(machine)
                    .into_iter()
                    .filter(|device| device.kind == DeviceKind::Net)
                    .map(|device| format!("{}:", device.name))
                    .collect();
                plain(nets, net, &format!("{machine}:"))
            }
            Some(_) => Vec::new(),
        }
    })
}

pub fn host_target() -> ArgValueCompleter {
    ArgValueCompleter::new(|typed: &OsStr| {
        let typed = lossy(typed);
        if typed.contains(':') {
            return Vec::new();
        }
        offered(Thing::Machine, &typed, "", ":")
    })
}

fn after_equals(thing: Thing, typed: &str) -> Vec<CompletionCandidate> {
    match typed.split_once('=') {
        Some((name, rest)) if !rest.contains(':') => offered(thing, rest, &format!("{name}="), ""),
        _ => Vec::new(),
    }
}

pub fn block_device() -> ArgValueCompleter {
    ArgValueCompleter::new(|typed: &OsStr| after_equals(Thing::Disk, &lossy(typed)))
}

pub fn net_device() -> ArgValueCompleter {
    ArgValueCompleter::new(|typed: &OsStr| after_equals(Thing::Network, &lossy(typed)))
}

pub fn device_name() -> ArgValueCompleter {
    ArgValueCompleter::new(|typed: &OsStr| {
        let Some(machine) = Line::read().first_argument() else {
            return Vec::new();
        };
        let names = devices(&machine)
            .into_iter()
            .map(|device| device.name)
            .collect();
        plain(names, &lossy(typed), "")
    })
}
