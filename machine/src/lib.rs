use std::path::{Path, PathBuf};

pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/virtax.machine.rs"));
}

macro_rules! name {
    ($($name:ident),*) => {$(
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<String> for $name {
            fn from(name: String) -> Self {
                Self(name)
            }
        }

        impl From<&str> for $name {
            fn from(name: &str) -> Self {
                Self(name.to_owned())
            }
        }

        impl From<$name> for String {
            fn from(name: $name) -> Self {
                name.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    )*};
}

name!(MachineName, BlockName, NetName, MachineAddress, VolumeName);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Bytes(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Architecture {
    X86_64,
    Arm64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HostFile(PathBuf);

impl HostFile {
    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

impl From<PathBuf> for HostFile {
    fn from(path: PathBuf) -> Self {
        Self(path)
    }
}

impl From<String> for HostFile {
    fn from(path: String) -> Self {
        Self(PathBuf::from(path))
    }
}

impl std::fmt::Display for HostFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.display().fmt(f)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub name: BlockName,
    pub volume: VolumeName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Net {
    pub name: NetName,
    pub address: MachineAddress,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    Kernel,
    Firmware,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Boot {
    pub by: By,
    pub block: BlockName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocks {
    pub first: Block,
    pub rest: Vec<Block>,
}

impl Blocks {
    pub fn iter(&self) -> impl Iterator<Item = &Block> {
        std::iter::once(&self.first).chain(&self.rest)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Most {
    pub cpus: u32,
    pub memory: Bytes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub name: MachineName,
    pub cpus: u32,
    pub memory: Bytes,
    pub most: Most,
    pub blocks: Blocks,
    pub boot: Boot,
    pub nets: Vec<Net>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Stopped,
    Running,
    Paused,
    Hibernated,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the boot block is not one of the machine's blocks")]
pub struct NoBootBlock {
    pub block: BlockName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a machine has this name already")]
pub struct NameTaken {
    pub machine: MachineName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("no such machine")]
pub struct NoSuchMachine {
    pub machine: MachineName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the machine cannot do this in the phase it is in")]
pub struct WrongPhase {
    pub phase: Phase,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceName {
    Block(BlockName),
    Net(NetName),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the machine has a block or a net of this name already")]
pub struct NameInUse {
    pub name: DeviceName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the machine has no block or net of this name")]
pub struct NoSuchDevice {
    pub name: DeviceName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("more than the machine can be grown to")]
pub struct OverMost {
    pub most: Most,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("what the machine was handed to start from does not match the way it boots")]
pub struct WrongFittings;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a net of the machine was given no tap")]
pub struct NoTap {
    pub net: NetName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a machine cannot lose the block it starts from")]
pub struct BootBlockStays {
    pub block: BlockName,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unreadable {
    #[error("the machine has no blocks")]
    NoBlocks,
    #[error("the machine says nothing of how it boots")]
    NoBoot,
    #[error("the machine says nothing of how far it can grow")]
    NoMost,
    #[error("unknown {what}: {value}")]
    Unknown { what: &'static str, value: i32 },
}

impl TryFrom<proto::Machine> for Machine {
    type Error = Unreadable;

    fn try_from(machine: proto::Machine) -> Result<Self, Unreadable> {
        let boot = machine.boot.ok_or(Unreadable::NoBoot)?;
        let by = match proto::boot::By::try_from(boot.by) {
            Ok(proto::boot::By::Kernel) => By::Kernel,
            Ok(proto::boot::By::Firmware) => By::Firmware,
            Err(_) => {
                return Err(Unreadable::Unknown {
                    what: "way to boot",
                    value: boot.by,
                });
            }
        };
        let most = machine.most.ok_or(Unreadable::NoMost)?;
        let mut blocks = machine.blocks.into_iter().map(|block| Block {
            name: block.name.into(),
            volume: block.volume.into(),
        });
        let first = blocks.next().ok_or(Unreadable::NoBlocks)?;
        Ok(Self {
            name: machine.name.into(),
            cpus: machine.cpus,
            memory: Bytes(machine.memory),
            most: Most {
                cpus: most.cpus,
                memory: Bytes(most.memory),
            },
            blocks: Blocks {
                first,
                rest: blocks.collect(),
            },
            boot: Boot {
                by,
                block: boot.block.into(),
            },
            nets: machine
                .nets
                .into_iter()
                .map(|net| Net {
                    name: net.name.into(),
                    address: net.address.into(),
                })
                .collect(),
        })
    }
}

impl From<Most> for proto::Most {
    fn from(most: Most) -> Self {
        Self {
            cpus: most.cpus,
            memory: most.memory.0,
        }
    }
}

impl From<Machine> for proto::Machine {
    fn from(machine: Machine) -> Self {
        Self {
            name: machine.name.into(),
            cpus: machine.cpus,
            memory: machine.memory.0,
            most: Some(machine.most.into()),
            blocks: std::iter::once(machine.blocks.first)
                .chain(machine.blocks.rest)
                .map(|block| proto::Block {
                    name: block.name.into(),
                    volume: block.volume.into(),
                })
                .collect(),
            boot: Some(proto::Boot {
                by: match machine.boot.by {
                    By::Kernel => proto::boot::By::Kernel,
                    By::Firmware => proto::boot::By::Firmware,
                }
                .into(),
                block: machine.boot.block.into(),
            }),
            nets: machine
                .nets
                .into_iter()
                .map(|net| proto::Net {
                    name: net.name.into(),
                    address: net.address.into(),
                })
                .collect(),
        }
    }
}

impl From<Phase> for proto::Phase {
    fn from(phase: Phase) -> Self {
        match phase {
            Phase::Stopped => Self::Stopped,
            Phase::Running => Self::Running,
            Phase::Paused => Self::Paused,
            Phase::Hibernated => Self::Hibernated,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_reads_back_as_it_was_written() {
        let machine = Machine {
            name: "one".into(),
            cpus: 2,
            memory: Bytes(1 << 30),
            most: Most {
                cpus: 4,
                memory: Bytes(2 << 30),
            },
            blocks: Blocks {
                first: Block {
                    name: "root".into(),
                    volume: "v".into(),
                },
                rest: vec![Block {
                    name: "data".into(),
                    volume: "w".into(),
                }],
            },
            boot: Boot {
                by: By::Kernel,
                block: "root".into(),
            },
            nets: vec![Net {
                name: "eth".into(),
                address: "10.0.0.2".into(),
            }],
        };
        assert_eq!(
            Machine::try_from(proto::Machine::from(machine.clone())),
            Ok(machine)
        );
    }

    #[test]
    fn a_machine_without_blocks_is_unreadable() {
        let mut machine = proto::Machine {
            boot: Some(proto::Boot::default()),
            most: Some(proto::Most::default()),
            ..Default::default()
        };
        assert_eq!(
            Machine::try_from(machine.clone()),
            Err(Unreadable::NoBlocks)
        );
        machine.boot = None;
        assert_eq!(Machine::try_from(machine), Err(Unreadable::NoBoot));
    }
}
