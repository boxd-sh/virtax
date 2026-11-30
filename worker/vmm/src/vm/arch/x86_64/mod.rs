mod acpi;
mod boot;
mod cpu;
mod layout;
mod legacy;

use std::sync::{Arc, Mutex};

use kvm_ioctls::{Kvm, VcpuFd, VmFd};
use tokio::sync::mpsc::UnboundedSender;
use vm_memory::GuestMemoryMmap;

pub use layout::{Stretch, ram};

use crate::fitting::Boot;
use crate::vm::Ending;
use crate::vm::bus::{Bus, Shared, shared};
use crate::vm::pci::{self, Root, Window};

pub const SERIAL_INTERRUPT: u32 = layout::SERIAL_IRQ;

pub fn create(vm: &VmFd) -> anyhow::Result<()> {
    vm.set_tss_address(0xfffb_d000)?;
    vm.create_irq_chip()?;
    Ok(())
}

pub fn windows(size: u64) -> Vec<(u64, u64)> {
    vec![
        (layout::MMIO32, layout::MMIO32_SIZE),
        (layout::mmio64(size), layout::MMIO64_SIZE),
    ]
}

pub fn bars() -> u64 {
    layout::MMIO32
}

pub fn devices(
    ports: &mut Bus,
    memory: &mut Bus,
    size: u64,
    serial: Shared,
    root: &Arc<Mutex<Root>>,
    endings: &UnboundedSender<Ending>,
) {
    ports.insert(u64::from(layout::SERIAL), 8, serial);
    ports.insert(
        u64::from(layout::I8042),
        5,
        shared(legacy::Keyboard::new(endings.clone())),
    );
    ports.insert(
        u64::from(layout::POWER),
        3,
        shared(legacy::Power::new(endings.clone())),
    );
    ports.insert(
        u64::from(layout::CLOCK),
        2,
        shared(legacy::Clock::default()),
    );
    let (ecam, configuration) = pci::devices(root);
    ports.insert(u64::from(layout::PCI_PORTS), 8, configuration);
    memory.insert(layout::ECAM, layout::ECAM_SIZE, ecam);
    for (base, length) in windows(size) {
        memory.insert(
            base,
            length,
            shared(Window {
                root: root.clone(),
                base,
            }),
        );
    }
}

pub fn boot(memory: &GuestMemoryMmap, size: u64, cpus: u8, how: &Boot) -> anyhow::Result<u64> {
    let Boot::Kernel {
        kernel,
        command_line,
        initramfs,
    } = how
    else {
        anyhow::bail!("booting by firmware is not built");
    };
    acpi::write(memory, size, cpus)?;
    let entry = boot::load(
        memory,
        size,
        &boot::Kernel {
            kernel,
            command_line,
            initramfs: initramfs.as_ref(),
        },
    )?;
    cpu::long_mode(memory)?;
    Ok(entry)
}

pub fn processor(kvm: &Kvm, vcpu: &VcpuFd, id: u8, count: u8, entry: u64) -> anyhow::Result<()> {
    vcpu.set_cpuid2(&cpu::cpuid(kvm, u32::from(id), u32::from(count))?)?;
    cpu::msrs(vcpu)?;
    cpu::registers(vcpu, entry)?;
    cpu::local_interrupts(vcpu)?;
    Ok(())
}
