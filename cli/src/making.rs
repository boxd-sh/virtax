#![expect(dead_code, reason = "the calls are wired once the control API lands")]

use std::collections::BTreeMap;

use clap::{Args, ValueEnum};

use crate::completion::{self, Thing};
use crate::failure::Failure;
use crate::words::{self, BlockDevice, Inner, NetDevice, SecretRef, Services};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Kind {
    #[value(help = "run a command from the files of an image with virtax's init")]
    Oci,
    #[value(help = "boot the system on the disk through firmware")]
    Efi,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum WhenItEnds {
    #[value(help = "the machine stops")]
    Stop,
    #[value(help = "init starts the command again in the same machine")]
    Restart,
    #[value(help = "init starts the command again when it failed")]
    RestartOnFailure,
}

#[derive(Args, Clone, Debug, Default)]
pub struct Making {
    #[arg(
        long,
        value_enum,
        help = "oci, to run a command from the files of an image with virtax's init; or efi, to boot the system on the disk through firmware. oci unless given"
    )]
    pub kind: Option<Kind>,
    #[arg(
        long,
        add = completion::thing(Thing::Point),
        help = "carry on from this point, with DISK as the boot disk: a copy of the point's boot disk, or the very disk it was taken of. The machine is then of the point's kind and size, and runs what the point's machine ran"
    )]
    pub point: Option<String>,
    #[arg(long, help = "how many processors it has; 1 unless given")]
    pub cpus: Option<u32>,
    #[arg(
        long,
        value_parser = words::size,
        help = "how much memory it has, such as 2G; 1G unless given"
    )]
    pub memory: Option<u64>,
    #[arg(
        long,
        help = "how many processors it can be grown to while it runs; as many as it starts with, unless given"
    )]
    pub most_cpus: Option<u32>,
    #[arg(
        long,
        value_parser = words::size,
        help = "how much memory it can be grown to while it runs; as much as it starts with, unless given"
    )]
    pub most_memory: Option<u64>,
    #[arg(
        long,
        allow_hyphen_values = true,
        help = "a word of the command to run, in place of what the image says to run first; give it once for each word"
    )]
    pub command: Vec<String>,
    #[arg(
        long,
        help = "the directory the command starts in, in place of the image's"
    )]
    pub workdir: Option<String>,
    #[arg(long, help = "the user the command runs as, in place of the image's")]
    pub user: Option<String>,
    #[arg(
        long,
        value_enum,
        help = "what happens when the command ends: the machine stops, which is what happens unless said; or init starts the command again in the same machine, always or only when it failed"
    )]
    pub when_it_ends: Option<WhenItEnds>,
    #[arg(
        long,
        add = completion::thing(Thing::GuestService),
        help = "a guest service it has; give it once for each"
    )]
    pub service: Vec<String>,
    #[arg(
        long,
        value_parser = words::block_device,
        add = completion::block_device(),
        help = "one more disk beside the boot disk, NAME=DISK or NAME=DISK:PATH; give it once for each"
    )]
    pub block: Vec<BlockDevice>,
    #[arg(
        long,
        value_parser = words::net_device,
        add = completion::net_device(),
        help = "a net, NAME=NETWORK or NAME=NETWORK:ADDRESS; give it once for each"
    )]
    pub net: Vec<NetDevice>,
    #[arg(
        long,
        add = completion::thing(Thing::Node),
        help = "the worker it goes on; the one the cluster picks, unless given"
    )]
    pub on: Option<String>,
    #[command(flatten)]
    pub idle: IdleFlags,
}

#[derive(Args, Clone, Debug, Default)]
pub struct IdleFlags {
    #[arg(
        long,
        value_parser = words::span,
        help = "pause it when it has been idle this long"
    )]
    pub pause_after: Option<u64>,
    #[arg(
        long,
        value_parser = words::span,
        help = "hibernate it when it has been idle this long"
    )]
    pub hibernate_after: Option<u64>,
    #[arg(
        long,
        help = "wake it when it is hibernated and a connection arrives for it through a public port or a host"
    )]
    pub wake_on_connection: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Idle {
    pub pause_after: Option<u64>,
    pub hibernate_after: Option<u64>,
    pub wake_on_connection: bool,
}

pub fn idle_of(flags: &IdleFlags) -> Option<Idle> {
    let given =
        flags.pause_after.is_some() || flags.hibernate_after.is_some() || flags.wake_on_connection;
    given.then_some(Idle {
        pause_after: flags.pause_after,
        hibernate_after: flags.hibernate_after,
        wake_on_connection: flags.wake_on_connection,
    })
}

pub const ONE_GIB: u64 = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Most {
    pub cpus: u32,
    pub memory: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cpus: u32,
    pub memory: u64,
    pub most: Option<Most>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    Point { point: String, disk: String },
    Efi { disk: String, size: Size },
    Oci { disk: String, size: Size },
}

fn not_from_point(flag: String) -> Failure {
    Failure::invalid(
        "a machine made from a point takes its kind, its size and what it runs from the point",
    )
    .detail("flag", flag)
}

fn nothing_inside(flag: String) -> Failure {
    Failure::invalid(
        "an efi machine runs nothing of virtax's, so it takes no command, variables, secrets or guest services",
    )
    .detail("flag", flag)
}

fn first_given<const N: usize>(given: [(&str, bool); N]) -> Option<String> {
    given
        .into_iter()
        .find_map(|(flag, given)| given.then(|| flag.to_owned()))
}

impl Making {
    fn inner(&self, inner: &Inner, services: &Services, args: &[String]) -> Option<String> {
        first_given([
            ("--command", !self.command.is_empty()),
            ("--workdir", self.workdir.is_some()),
            ("--user", self.user.is_some()),
            ("--when-it-ends", self.when_it_ends.is_some()),
            ("--service", !self.service.is_empty()),
            ("--config", !services.config.is_empty()),
            ("--env", !inner.env.is_empty()),
            ("--env-secret", !inner.env_secret.is_empty()),
            ("--env-from", !inner.env_from.is_empty()),
            ("--file", !inner.file.is_empty()),
        ])
        .or_else(|| args.first().cloned())
    }

    fn sized(&self) -> Option<String> {
        first_given([
            ("--kind", self.kind.is_some()),
            ("--cpus", self.cpus.is_some()),
            ("--memory", self.memory.is_some()),
            ("--most-cpus", self.most_cpus.is_some()),
            ("--most-memory", self.most_memory.is_some()),
        ])
    }

    fn size(&self) -> Size {
        let cpus = self.cpus.unwrap_or(1);
        let memory = self.memory.unwrap_or(ONE_GIB);
        let most = (self.most_cpus.is_some() || self.most_memory.is_some()).then(|| Most {
            cpus: self.most_cpus.unwrap_or(cpus),
            memory: self.most_memory.unwrap_or(memory),
        });
        Size { cpus, memory, most }
    }

    pub fn start(
        &self,
        disk: &str,
        args: &[String],
        inner: &Inner,
        services: &Services,
    ) -> Result<Start, Failure> {
        let inside = self.inner(inner, services, args);
        if let Some(point) = &self.point {
            if let Some(taken) = self.sized().or(inside) {
                return Err(not_from_point(taken));
            }
            return Ok(Start::Point {
                point: point.clone(),
                disk: disk.to_owned(),
            });
        }
        let size = self.size();
        match self.kind {
            Some(Kind::Efi) => match inside {
                Some(flag) => Err(nothing_inside(flag)),
                None => Ok(Start::Efi {
                    disk: disk.to_owned(),
                    size,
                }),
            },
            Some(Kind::Oci) | None => Ok(Start::Oci {
                disk: disk.to_owned(),
                size,
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Variable {
    Value(String),
    Secret(SecretRef),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Environment {
    pub env: BTreeMap<String, Variable>,
    pub env_from: Vec<String>,
    pub files: Vec<(String, SecretRef)>,
}

fn secret(word: &str) -> Result<SecretRef, Failure> {
    words::secret(word).map_err(Failure::invalid)
}

pub fn environment(flags: &Inner) -> Result<Environment, Failure> {
    let mut env = BTreeMap::new();
    let plain = flags
        .env
        .iter()
        .map(|(name, value)| Ok::<_, Failure>((name, Variable::Value(value.clone()))));
    let secrets = flags
        .env_secret
        .iter()
        .map(|(name, word)| Ok((name, Variable::Secret(secret(word)?))));
    for variable in plain.chain(secrets) {
        let (name, value) = variable?;
        if env.insert(name.clone(), value).is_some() {
            return Err(Failure::invalid(format!(
                "the variable '{name}' is given twice"
            )));
        }
    }
    let files = flags
        .file
        .iter()
        .map(|(path, word)| Ok((path.clone(), secret(word)?)))
        .collect::<Result<_, Failure>>()?;
    Ok(Environment {
        env,
        env_from: flags.env_from.clone(),
        files,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct UsesService {
    pub service: String,
    pub config: Option<serde_json::Value>,
}

pub fn services(names: &[String], flags: &Services) -> Result<Vec<UsesService>, Failure> {
    let mut configs = BTreeMap::new();
    for (service, text) in &flags.config {
        if !names.contains(service) {
            return Err(Failure::invalid(format!(
                "'{service}' in --config is not one of the guest services given"
            )));
        }
        let config = serde_json::from_str::<serde_json::Value>(text).map_err(|_| {
            Failure::invalid(format!(
                "the config '{text}' of the guest service '{service}' is not JSON"
            ))
        })?;
        configs.insert(service.clone(), config);
    }
    Ok(names
        .iter()
        .map(|service| UsesService {
            service: service.clone(),
            config: configs.get(service).cloned(),
        })
        .collect())
}
