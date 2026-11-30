use std::collections::BTreeMap;

use virtax_host_module::MemoryName;
use virtax_machine::{BlockName, By, HostFile, Machine, NetName, NoTap, WrongFittings};

use crate::proto;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TapName(String);

impl TapName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Boot {
    Kernel {
        kernel: HostFile,
        command_line: String,
        initramfs: Option<HostFile>,
    },
    Firmware {
        firmware: HostFile,
    },
}

impl Boot {
    fn by(&self) -> By {
        match self {
            Self::Kernel { .. } => By::Kernel,
            Self::Firmware { .. } => By::Firmware,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fittings {
    pub boot: Boot,
    pub taps: BTreeMap<NetName, TapName>,
    pub memory: Option<MemoryName>,
    pub files: BTreeMap<BlockName, HostFile>,
}

#[derive(Debug, thiserror::Error)]
pub enum Unreadable {
    #[error("the fittings say nothing of what the machine starts from")]
    NoBoot,
    #[error(transparent)]
    Memory(#[from] virtax_host_module::BadName),
}

impl TryFrom<proto::Fittings> for Fittings {
    type Error = Unreadable;

    fn try_from(fittings: proto::Fittings) -> Result<Self, Unreadable> {
        let boot = match fittings.boot.ok_or(Unreadable::NoBoot)? {
            proto::fittings::Boot::Kernel(kernel) => Boot::Kernel {
                kernel: kernel.kernel.into(),
                command_line: kernel.command_line,
                initramfs: kernel.initramfs.map(HostFile::from),
            },
            proto::fittings::Boot::Firmware(firmware) => Boot::Firmware {
                firmware: firmware.firmware.into(),
            },
        };
        Ok(Self {
            boot,
            taps: fittings
                .taps
                .into_iter()
                .map(|tap| (NetName::from(tap.net), TapName(tap.tap)))
                .collect(),
            memory: fittings.memory.map(MemoryName::try_from).transpose()?,
            files: fittings
                .files
                .into_iter()
                .map(|file| (BlockName::from(file.block), HostFile::from(file.file)))
                .collect(),
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Mismatch {
    #[error(transparent)]
    NoTap(NoTap),
    #[error(transparent)]
    WrongFittings(WrongFittings),
}

impl Fittings {
    pub fn suit(&self, machine: &Machine) -> Result<(), Mismatch> {
        if let Some(net) = machine
            .nets
            .iter()
            .find(|net| !self.taps.contains_key(&net.name))
        {
            return Err(Mismatch::NoTap(NoTap {
                net: net.name.clone(),
            }));
        }
        if self.boot.by() != machine.boot.by {
            return Err(Mismatch::WrongFittings(WrongFittings));
        }
        Ok(())
    }
}
