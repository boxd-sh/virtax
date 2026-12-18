//! A machine's saved state on arm64: each processor's registers as
//! KVM_GET_REG_LIST names them and its power state, and the vGICv3's and the
//! ITS's registers (gic::saved). The counter is among the registers
//! (KVM_REG_ARM_TIMER_CNT), so a restored machine's clock goes on from where
//! it was saved.

use anyhow::Context;
use kvm_bindings::{KVM_REG_SIZE_MASK, KVM_REG_SIZE_SHIFT, RegList, kvm_mp_state};
use kvm_ioctls::{Kvm, VcpuFd, VmFd};

use super::gic::{self, Irqchip};
use super::shown::Shown;
use crate::proto::saved;

const MOST_REGISTERS: usize = 500;

pub struct Host;

impl Host {
    pub fn new(_kvm: &Kvm) -> anyhow::Result<Self> {
        Ok(Self)
    }
}

fn width(id: u64) -> usize {
    1 << ((id & KVM_REG_SIZE_MASK) >> KVM_REG_SIZE_SHIFT)
}

pub fn save_processor(vcpu: &VcpuFd, _host: &Host) -> anyhow::Result<saved::Processor> {
    let mut list = RegList::new(MOST_REGISTERS)
        .map_err(|error| anyhow::anyhow!("cannot list a processor's registers: {error:?}"))?;
    vcpu.get_reg_list(&mut list)
        .context("cannot list a processor's registers")?;
    let registers = list
        .as_slice()
        .iter()
        .map(|&id| {
            let mut value = vec![0; width(id)];
            vcpu.get_one_reg(id, &mut value)
                .with_context(|| format!("cannot read register {id:#x}"))?;
            Ok(saved::Register { id, value })
        })
        .collect::<anyhow::Result<_>>()?;
    let state = vcpu.get_mp_state()?;
    Ok(saved::Processor {
        mp_state: state.mp_state.to_le_bytes().to_vec(),
        registers,
        ..Default::default()
    })
}

pub fn restore_processor(
    vcpu: &VcpuFd,
    saved: &saved::Processor,
    _host: &Host,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        !saved.registers.is_empty(),
        "the state holds no registers of an arm64 processor"
    );
    for register in &saved.registers {
        vcpu.set_one_reg(register.id, &register.value)
            .with_context(|| format!("this host does not take register {:#x}", register.id))?;
    }
    let bytes: [u8; 4] = saved
        .mp_state
        .as_slice()
        .try_into()
        .context("the state's power state of a processor is not 4 bytes")?;
    vcpu.set_mp_state(kvm_mp_state {
        mp_state: u32::from_le_bytes(bytes),
    })?;
    Ok(())
}

pub fn processor_as(
    _vcpu: &VcpuFd,
    _first: &saved::Processor,
    _id: u8,
    _count: u8,
) -> anyhow::Result<()> {
    anyhow::bail!("an arm64 machine gains no processor while it is saved")
}

pub fn save_chips(_vm: &VmFd, irqchip: &Irqchip) -> anyhow::Result<saved::Chips> {
    let cpus = *irqchip.cpus.get().context("the GIC was never set up")?;
    Ok(saved::Chips {
        gic: gic::saved::save(irqchip, cpus)?,
        ..Default::default()
    })
}

pub fn restore_chips(_vm: &VmFd, irqchip: &Irqchip, saved: &saved::Chips) -> anyhow::Result<()> {
    anyhow::ensure!(
        !saved.gic.is_empty(),
        "the state holds no GICv3 of an arm64 machine"
    );
    gic::saved::restore(irqchip, &saved.gic)
}

pub fn shown_here(_kvm: &Kvm, _count: u8) -> anyhow::Result<Shown> {
    Ok(Shown)
}

pub fn shown_saved<'a>(
    _saved: impl IntoIterator<Item = &'a saved::Processor>,
) -> anyhow::Result<Shown> {
    Ok(Shown)
}
