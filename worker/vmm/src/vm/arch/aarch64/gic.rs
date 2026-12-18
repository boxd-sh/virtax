//! The kernel's vGICv3 and its ITS (Documentation/virt/kvm/devices/
//! arm-vgic-v3.rst and arm-vgic-its.rst): made before the processors, set
//! up once all of them exist.

use anyhow::Context;
use kvm_bindings::{
    KVM_DEV_ARM_VGIC_CTRL_INIT, KVM_DEV_ARM_VGIC_GRP_ADDR, KVM_DEV_ARM_VGIC_GRP_CTRL,
    KVM_DEV_ARM_VGIC_GRP_NR_IRQS, KVM_VGIC_ITS_ADDR_TYPE, KVM_VGIC_V3_ADDR_TYPE_DIST,
    KVM_VGIC_V3_ADDR_TYPE_REDIST, kvm_create_device, kvm_device_attr,
    kvm_device_type_KVM_DEV_TYPE_ARM_VGIC_ITS, kvm_device_type_KVM_DEV_TYPE_ARM_VGIC_V3,
};
use kvm_ioctls::{Cap, DeviceFd, VmFd};

use super::layout;

pub const LINES: u32 = 32;

pub struct Irqchip {
    pub(super) gic: DeviceFd,
    pub(super) its: DeviceFd,
}

fn device(vm: &VmFd, kind: u32, what: &str) -> anyhow::Result<DeviceFd> {
    let mut device = kvm_create_device {
        type_: kind,
        fd: 0,
        flags: 0,
    };
    vm.create_device(&mut device)
        .with_context(|| format!("this host's KVM cannot make a {what}"))
}

pub(super) fn set(device: &DeviceFd, group: u32, attr: u64, value: u64) -> anyhow::Result<()> {
    device.set_device_attr(&kvm_device_attr {
        flags: 0,
        group,
        attr,
        addr: value,
    })?;
    Ok(())
}

fn at(device: &DeviceFd, kind: u32, address: &u64) -> anyhow::Result<()> {
    set(
        device,
        KVM_DEV_ARM_VGIC_GRP_ADDR,
        u64::from(kind),
        std::ptr::from_ref(address) as u64,
    )
}

pub fn create(vm: &VmFd) -> anyhow::Result<Irqchip> {
    let gic = device(vm, kvm_device_type_KVM_DEV_TYPE_ARM_VGIC_V3, "GICv3")?;
    at(&gic, KVM_VGIC_V3_ADDR_TYPE_DIST, &layout::GIC_DISTRIBUTOR)?;
    at(
        &gic,
        KVM_VGIC_V3_ADDR_TYPE_REDIST,
        &layout::GIC_REDISTRIBUTORS,
    )?;
    let lines = layout::FIRST_SPI + LINES;
    set(
        &gic,
        KVM_DEV_ARM_VGIC_GRP_NR_IRQS,
        0,
        std::ptr::from_ref(&lines) as u64,
    )?;
    let its = device(vm, kvm_device_type_KVM_DEV_TYPE_ARM_VGIC_ITS, "GICv3 ITS")?;
    at(&its, KVM_VGIC_ITS_ADDR_TYPE, &layout::GIC_ITS)?;
    anyhow::ensure!(
        vm.check_extension(Cap::MsiDevid),
        "this host's KVM cannot route a message interrupt by its device (KVM_CAP_MSI_DEVID)"
    );
    Ok(Irqchip { gic, its })
}

pub fn ready(irqchip: &Irqchip) -> anyhow::Result<()> {
    set(
        &irqchip.gic,
        KVM_DEV_ARM_VGIC_GRP_CTRL,
        u64::from(KVM_DEV_ARM_VGIC_CTRL_INIT),
        0,
    )
    .context("cannot set up the GICv3")?;
    set(
        &irqchip.its,
        KVM_DEV_ARM_VGIC_GRP_CTRL,
        u64::from(KVM_DEV_ARM_VGIC_CTRL_INIT),
        0,
    )
    .context("cannot set up the GICv3's ITS")
}
