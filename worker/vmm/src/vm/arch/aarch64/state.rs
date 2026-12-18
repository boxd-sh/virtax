use kvm_ioctls::{Kvm, VcpuFd, VmFd};

use super::gic::Irqchip;
use super::shown::Shown;
use crate::proto::saved;

const NOT_YET: &str = "a machine's saved state is not built on arm64 yet";

pub struct Host;

impl Host {
    pub fn new(_kvm: &Kvm) -> anyhow::Result<Self> {
        Ok(Self)
    }
}

pub fn save_processor(_vcpu: &VcpuFd, _host: &Host) -> anyhow::Result<saved::Processor> {
    anyhow::bail!(NOT_YET)
}

pub fn restore_processor(
    _vcpu: &VcpuFd,
    _saved: &saved::Processor,
    _host: &Host,
) -> anyhow::Result<()> {
    anyhow::bail!(NOT_YET)
}

pub fn processor_as(
    _vcpu: &VcpuFd,
    _first: &saved::Processor,
    _id: u8,
    _count: u8,
) -> anyhow::Result<()> {
    anyhow::bail!(NOT_YET)
}

pub fn save_chips(_vm: &VmFd, _irqchip: &Irqchip) -> anyhow::Result<saved::Chips> {
    anyhow::bail!(NOT_YET)
}

pub fn restore_chips(_vm: &VmFd, _irqchip: &Irqchip, _saved: &saved::Chips) -> anyhow::Result<()> {
    anyhow::bail!(NOT_YET)
}

pub fn shown_here(_kvm: &Kvm, _count: u8) -> anyhow::Result<Shown> {
    Ok(Shown)
}

pub fn shown_saved<'a>(
    _saved: impl IntoIterator<Item = &'a saved::Processor>,
) -> anyhow::Result<Shown> {
    Ok(Shown)
}
