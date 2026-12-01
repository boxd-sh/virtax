use std::collections::{BTreeMap, HashMap};

use clap::{Args, ValueEnum};

use crate::completion::{self, Thing};
use crate::failure::Failure;
use virtax_machine::proto;

use crate::words::{
    self, Action, BlockDevice, Describe, Filter, Inner, NetDevice, Ports, Protocol, Redescribe,
    Rule, Services,
};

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

pub fn idle_of(flags: &IdleFlags) -> Option<proto::Idle> {
    let given =
        flags.pause_after.is_some() || flags.hibernate_after.is_some() || flags.wake_on_connection;
    given.then_some(proto::Idle {
        pause_after: flags.pause_after,
        hibernate_after: flags.hibernate_after,
        wake_on_connection: flags.wake_on_connection.then_some(true),
    })
}

pub const ONE_GIB: u64 = 1 << 30;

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

fn labels(pairs: &[(String, String)]) -> HashMap<String, String> {
    pairs
        .iter()
        .cloned()
        .collect::<BTreeMap<_, _>>()
        .into_iter()
        .collect()
}

pub fn described(flags: &Describe) -> proto::Described {
    proto::Described {
        name: flags.name.clone(),
        labels: (!flags.label.is_empty()).then(|| proto::Labels {
            labels: labels(&flags.label),
        }),
        tags: (!flags.tag.is_empty()).then(|| proto::Tags {
            tags: flags.tag.clone(),
        }),
    }
}

pub fn redescribed(flags: &Redescribe) -> proto::Described {
    let mut described = described(&flags.describe);
    if flags.no_labels {
        described.labels = Some(proto::Labels::default());
    }
    if flags.no_tags {
        described.tags = Some(proto::Tags::default());
    }
    described
}

pub fn matching(flags: &Filter) -> proto::Matching {
    proto::Matching {
        name: flags.name.clone(),
        labels: labels(&flags.label),
        tags: flags.tag.clone(),
    }
}

pub fn block(device: &BlockDevice) -> proto::Device {
    proto::Device {
        kind: Some(proto::device::Kind::Block(proto::BlockDevice {
            name: device.name.clone(),
            disk: device.disk.clone(),
            mount_at: device.mount_at.clone(),
        })),
    }
}

pub fn everything() -> proto::Egress {
    proto::Egress {
        egress: Some(proto::egress::Egress::Everything(true)),
    }
}

pub fn net(device: &NetDevice) -> proto::Device {
    proto::Device {
        kind: Some(proto::device::Kind::Net(proto::NetDevice {
            name: device.name.clone(),
            network: device.network.clone(),
            address: device.address.clone(),
            egress: Some(everything()),
        })),
    }
}

pub fn rule(rule: &Rule) -> proto::Rule {
    let action = match rule.action {
        Action::Allow => proto::rule::Action::Allow,
        Action::Deny => proto::rule::Action::Deny,
    };
    let protocol = rule.protocol.map(|protocol| match protocol {
        Protocol::Tcp => proto::rule::Protocol::Tcp,
        Protocol::Udp => proto::rule::Protocol::Udp,
        Protocol::Icmp => proto::rule::Protocol::Icmp,
    });
    let ports = rule
        .ports
        .iter()
        .map(|ports| proto::PortOrRange {
            port_or_range: Some(match *ports {
                Ports::One(port) => proto::port_or_range::PortOrRange::Port(port.into()),
                Ports::Span(from, to) => {
                    proto::port_or_range::PortOrRange::Ports(proto::PortRange {
                        from: from.into(),
                        to: to.into(),
                    })
                }
            }),
        })
        .collect();
    proto::Rule {
        action: action.into(),
        to: rule.block.clone(),
        protocol: protocol.map(Into::into),
        ports,
    }
}

pub fn kind(kind: Kind) -> proto::Kind {
    match kind {
        Kind::Oci => proto::Kind::Oci,
        Kind::Efi => proto::Kind::Efi,
    }
}

fn when_it_ends(when: WhenItEnds) -> proto::WhenItEnds {
    match when {
        WhenItEnds::Stop => proto::WhenItEnds::Stop,
        WhenItEnds::Restart => proto::WhenItEnds::Restart,
        WhenItEnds::RestartOnFailure => proto::WhenItEnds::RestartOnFailure,
    }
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

    fn size(&self) -> proto::Size {
        let cpus = self.cpus.unwrap_or(1);
        let memory = self.memory.unwrap_or(ONE_GIB);
        let most = (self.most_cpus.is_some() || self.most_memory.is_some()).then(|| proto::Most {
            cpus: self.most_cpus.unwrap_or(cpus),
            memory: self.most_memory.unwrap_or(memory),
        });
        proto::Size { cpus, memory, most }
    }

    fn inside(
        &self,
        args: &[String],
        inner: &Inner,
        services: &Services,
    ) -> Result<proto::Inside, Failure> {
        Ok(proto::Inside {
            run: Some(proto::Run {
                command: self.command.clone(),
                args: args.to_vec(),
                workdir: self.workdir.clone(),
                user: self.user.clone(),
                when_it_ends: self.when_it_ends.map(|when| when_it_ends(when).into()),
            }),
            environment: Some(environment(inner)?),
            services: self::services(&self.service, services)?,
        })
    }

    pub fn start(
        &self,
        disk: &str,
        args: &[String],
        inner: &Inner,
        services: &Services,
    ) -> Result<proto::Start, Failure> {
        let inside = self.inner(inner, services, args);
        if let Some(point) = &self.point {
            if let Some(taken) = self.sized().or(inside) {
                return Err(not_from_point(taken));
            }
            return Ok(proto::Start {
                from: Some(proto::start::From::Point(proto::FromPoint {
                    point: point.clone(),
                    disk: disk.to_owned(),
                })),
            });
        }
        let size = Some(self.size());
        let from = match self.kind {
            Some(Kind::Efi) => match inside {
                Some(flag) => return Err(nothing_inside(flag)),
                None => proto::start::From::Efi(proto::FromEfi {
                    disk: disk.to_owned(),
                    size,
                }),
            },
            Some(Kind::Oci) | None => proto::start::From::Oci(Box::new(proto::FromOci {
                disk: disk.to_owned(),
                size,
                inside: Some(self.inside(args, inner, services)?),
            })),
        };
        Ok(proto::Start { from: Some(from) })
    }

    pub fn devices(&self) -> Vec<proto::Device> {
        self.block
            .iter()
            .map(block)
            .chain(self.net.iter().map(net))
            .collect()
    }
}

fn secret(word: &str) -> Result<proto::SecretRef, Failure> {
    let secret = words::secret(word).map_err(Failure::invalid)?;
    Ok(proto::SecretRef {
        store: secret.store,
        name: secret.name,
    })
}

pub fn environment(flags: &Inner) -> Result<proto::Environment, Failure> {
    let mut env = HashMap::new();
    let plain = flags.env.iter().map(|(name, value)| {
        Ok::<_, Failure>((name, proto::env_value::EnvValue::Value(value.clone())))
    });
    let secrets = flags
        .env_secret
        .iter()
        .map(|(name, word)| Ok((name, proto::env_value::EnvValue::Secret(secret(word)?))));
    for variable in plain.chain(secrets) {
        let (name, value) = variable?;
        let value = proto::EnvValue {
            env_value: Some(value),
        };
        if env.insert(name.clone(), value).is_some() {
            return Err(Failure::invalid(format!(
                "the variable '{name}' is given twice"
            )));
        }
    }
    let files = flags
        .file
        .iter()
        .map(|(path, word)| {
            Ok(proto::SecretFile {
                path: path.clone(),
                secret: Some(secret(word)?),
                mode: None,
                user: None,
            })
        })
        .collect::<Result<_, Failure>>()?;
    Ok(proto::Environment {
        env,
        env_from: flags.env_from.clone(),
        files,
    })
}

pub fn services(names: &[String], flags: &Services) -> Result<Vec<proto::UsesService>, Failure> {
    let mut configs = BTreeMap::new();
    for (service, text) in &flags.config {
        if !names.contains(service) {
            return Err(Failure::invalid(format!(
                "'{service}' in --config is not one of the guest services given"
            )));
        }
        if serde_json::from_str::<serde_json::Value>(text).is_err() {
            return Err(Failure::invalid(format!(
                "the config '{text}' of the guest service '{service}' is not JSON"
            )));
        }
        configs.insert(service.clone(), text.clone());
    }
    Ok(names
        .iter()
        .map(|service| proto::UsesService {
            service: service.clone(),
            config: configs.get(service).cloned(),
        })
        .collect())
}
