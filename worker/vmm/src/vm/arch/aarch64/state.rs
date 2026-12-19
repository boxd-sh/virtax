//! A machine's saved state on arm64: each processor's registers as
//! KVM_GET_REG_LIST names them and its power state, and the vGICv3's and the
//! ITS's registers (gic::saved). The counter is among the registers
//! (KVM_REG_ARM_TIMER_CNT), so a restored machine's clock goes on from where
//! it was saved.

use anyhow::Context;
use kvm_bindings::{
    KVM_REG_ARM64, KVM_REG_ARM64_SYSREG, KVM_REG_SIZE_MASK, KVM_REG_SIZE_SHIFT, KVM_REG_SIZE_U64,
    RegList, kvm_mp_state,
};
use kvm_ioctls::{Kvm, VcpuFd, VmFd};

use super::cpu;
use super::machine::Irqchip;
use super::shown::{REGISTERS, Register, Shown};
use super::{gic, gic_v2};
use crate::proto::saved;

const MOST_REGISTERS: usize = 500;

pub struct Host {
    shown: Shown,
}

impl Host {
    pub fn new(kvm: &Kvm) -> anyhow::Result<Self> {
        Ok(Self {
            shown: offered(kvm)?,
        })
    }
}

fn identity(register: Register) -> u64 {
    let (op0, op1, crn, crm, op2) = register.encoding();
    KVM_REG_ARM64
        | KVM_REG_SIZE_U64
        | u64::from(KVM_REG_ARM64_SYSREG)
        | (op0 << 14)
        | (op1 << 11)
        | (crn << 7)
        | (crm << 3)
        | op2
}

/// What a processor of this host is given when it is made: every ID register
/// as KVM sets it for a new machine, which shows it all this host has.
fn offered(kvm: &Kvm) -> anyhow::Result<Shown> {
    static OFFERED: std::sync::OnceLock<Shown> = std::sync::OnceLock::new();
    if let Some(shown) = OFFERED.get() {
        return Ok(shown.clone());
    }
    let shown = read_offered(kvm)?;
    Ok(OFFERED.get_or_init(|| shown).clone())
}

fn read_offered(kvm: &Kvm) -> anyhow::Result<Shown> {
    let vm = kvm
        .create_vm()
        .context("cannot make a machine to read this host's processor")?;
    let vcpu = vm.create_vcpu(0)?;
    cpu::init(&vm, &vcpu, true)?;
    let mut values = Vec::new();
    for register in REGISTERS {
        let mut value = [0; 8];
        if vcpu.get_one_reg(identity(register), &mut value).is_ok() {
            values.push((register, u64::from_le_bytes(value)));
        }
    }
    Ok(Shown::of(values))
}

impl Shown {
    /// All this host can show a machine, as its KVM says.
    pub fn here() -> anyhow::Result<Self> {
        offered(&Kvm::new()?)
    }
}

fn shown_of(processor: &saved::Processor) -> Shown {
    Shown::of(REGISTERS.into_iter().filter_map(|register| {
        let id = identity(register);
        let saved = processor.registers.iter().find(|saved| saved.id == id)?;
        let bytes: [u8; 8] = saved.value.as_slice().try_into().ok()?;
        Some((register, u64::from_le_bytes(bytes)))
    }))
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
    host: &Host,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        !saved.registers.is_empty(),
        "the state holds no registers of an arm64 processor"
    );
    let missing = shown_of(saved).lacks(&host.shown);
    anyhow::ensure!(
        missing.is_empty(),
        "this host's processor lacks what the machine was shown: {}",
        missing.join(", ")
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
    Ok(())
}

pub fn save_chips(_vm: &VmFd, irqchip: &Irqchip) -> anyhow::Result<saved::Chips> {
    let gic = match irqchip {
        Irqchip::V3(chip) => {
            let cpus = *chip.cpus.get().context("the GIC was never set up")?;
            gic::saved::save(chip, cpus)?
        }
        Irqchip::V2(chip) => {
            let cpus = *chip.cpus.get().context("the GIC was never set up")?;
            gic_v2::saved::save(chip, cpus)?
        }
    };
    Ok(saved::Chips {
        gic,
        interrupt_controller: irqchip.controller().into(),
        ..Default::default()
    })
}

/// The words a machine's interrupt controller is said in.
fn named(controller: saved::InterruptController) -> &'static str {
    match controller {
        saved::InterruptController::GicV3 => "gic-v3",
        saved::InterruptController::GicV2 => "gic-v2",
    }
}

pub fn restore_chips(_vm: &VmFd, irqchip: &Irqchip, saved: &saved::Chips) -> anyhow::Result<()> {
    let was = saved.interrupt_controller();
    anyhow::ensure!(
        was == irqchip.controller(),
        "the state is of a machine with a {}, and this one is built with a {}: a machine keeps its interrupt controller for life",
        named(was),
        named(irqchip.controller())
    );
    match irqchip {
        Irqchip::V3(chip) => {
            anyhow::ensure!(
                !saved.gic.is_empty(),
                "the state holds no GICv3 of an arm64 machine"
            );
            gic::saved::restore(chip, &saved.gic)
        }
        Irqchip::V2(chip) => {
            anyhow::ensure!(
                !saved.gic.is_empty(),
                "the state holds no GICv2 of an arm64 machine"
            );
            gic_v2::saved::restore(chip, &saved.gic)
        }
    }
}

pub fn shown_here(kvm: &Kvm, _count: u8) -> anyhow::Result<Shown> {
    offered(kvm)
}

pub fn shown_saved<'a>(
    saved: impl IntoIterator<Item = &'a saved::Processor>,
) -> anyhow::Result<Shown> {
    saved
        .into_iter()
        .next()
        .map(shown_of)
        .context("the state holds no processor")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "reads this host's processor: needs KVM on arm64"]
    fn this_host_shows_its_processor_and_lacks_nothing_of_it() {
        let here = Shown::here().unwrap();
        println!("this host shows: {here}");
        assert!(here.to_string().starts_with("MIDR_EL1 0x"));
        assert!(here.lacks(&here).is_empty());
        assert_eq!(here.to_string().parse::<Shown>().unwrap(), here);
    }
}
