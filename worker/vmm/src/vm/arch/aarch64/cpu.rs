//! A processor's start: KVM_ARM_VCPU_INIT with PSCI 0.2, every processor but
//! the first powered off until the machine starts it, and the first's
//! registers as Documentation/arch/arm64/booting.rst asks.

use anyhow::Context;
use kvm_bindings::{
    KVM_ARM_VCPU_POWER_OFF, KVM_ARM_VCPU_PSCI_0_2, KVM_REG_ARM_CORE, KVM_REG_ARM64,
    KVM_REG_SIZE_U64, kvm_vcpu_init,
};
use kvm_ioctls::{VcpuFd, VmFd};

const PC: u64 = 32;
const PSTATE: u64 = 33;
const EL1H_MASKED: u64 = 0x3c5;

pub fn core(index: u64) -> u64 {
    KVM_REG_ARM64 | KVM_REG_SIZE_U64 | u64::from(KVM_REG_ARM_CORE) | (index * 8 / 4)
}

pub fn preferred(vm: &VmFd) -> anyhow::Result<kvm_vcpu_init> {
    let mut init = kvm_vcpu_init::default();
    vm.get_preferred_target(&mut init)
        .context("this host's KVM names no processor to give a machine")?;
    Ok(init)
}

pub fn init(vm: &VmFd, vcpu: &VcpuFd, first: bool) -> anyhow::Result<()> {
    let mut init = preferred(vm)?;
    init.features[0] |= 1 << KVM_ARM_VCPU_PSCI_0_2;
    if !first {
        init.features[0] |= 1 << KVM_ARM_VCPU_POWER_OFF;
    }
    vcpu.vcpu_init(&init).context("cannot start a processor")?;
    Ok(())
}

pub fn set(vcpu: &VcpuFd, id: u64, value: u64) -> anyhow::Result<()> {
    vcpu.set_one_reg(id, &value.to_le_bytes())?;
    Ok(())
}

/// Moves a processor past the instruction it stopped at (every arm64
/// instruction of a 64-bit machine is 4 bytes).
pub fn step(vcpu: &VcpuFd) -> anyhow::Result<()> {
    let mut pc = [0_u8; 8];
    vcpu.get_one_reg(core(PC), &mut pc)?;
    set(vcpu, core(PC), u64::from_le_bytes(pc) + 4)
}

pub fn registers(vcpu: &VcpuFd, entry: u64, tree: u64) -> anyhow::Result<()> {
    set(vcpu, core(PSTATE), EL1H_MASKED)?;
    set(vcpu, core(0), tree)?;
    set(vcpu, core(PC), entry)
}
