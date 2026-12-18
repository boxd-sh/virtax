#![cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]

mod clock;
mod fdt;
mod image;
mod layout;
mod shown;
mod tree;

#[cfg(target_arch = "aarch64")]
mod boot;
#[cfg(target_arch = "aarch64")]
mod cpu;
#[cfg(target_arch = "aarch64")]
mod gic;
#[cfg(target_arch = "aarch64")]
mod psci;
#[cfg(target_arch = "aarch64")]
mod state;

#[cfg(target_arch = "aarch64")]
pub use machine::*;

#[cfg(target_arch = "aarch64")]
mod machine {
    use std::sync::{Arc, Mutex};

    use kvm_bindings::{
        KVM_ARM_IRQ_TYPE_SHIFT, KVM_ARM_IRQ_TYPE_SPI, KVM_IRQ_ROUTING_IRQCHIP, KVM_IRQ_ROUTING_MSI,
        KVM_MSI_VALID_DEVID, kvm_irq_routing_entry,
    };
    use kvm_ioctls::{Kvm, VcpuFd, VmFd};
    use tokio::sync::mpsc::UnboundedSender;
    use vm_memory::GuestMemoryMmap;

    pub use super::gic::Irqchip;
    pub use super::layout::{COMEBACK, GENERATION, Stretch, ram};
    pub use super::psci::Psci;
    pub use super::shown::{NotShown, Shown};
    pub use super::state::{
        Host, processor_as, restore_chips, restore_processor, save_chips, save_processor,
        shown_here, shown_saved,
    };
    use super::{boot as loading, cpu, gic, layout, psci};
    use crate::fitting::Boot;
    use crate::vm::bus::{Bus, Shared};
    use crate::vm::hotplug::{Event, Hotplug};
    use crate::vm::pci::{self, Root, Window};
    use crate::vm::{Ending, Room};

    pub const ARCHITECTURE: crate::proto::saved::Architecture =
        crate::proto::saved::Architecture::Arm64;

    pub const PINS: u32 = gic::LINES;

    /// A machine with nothing but its interrupt controller and one
    /// processor (KVM takes no irqfd before its GIC is set up), for tests
    /// that make devices against KVM.
    #[cfg(test)]
    pub fn machine_for_tests() -> VmFd {
        let vm = Kvm::new().expect("KVM").create_vm().expect("a VM");
        let irqchip = create(&vm).expect("a GICv3");
        let vcpu = vm.create_vcpu(0).expect("a processor");
        ready(&vm, &irqchip, &[vcpu]).expect("the GICv3 set up");
        vm
    }
    pub const PROCESSORS_FIRST: bool = true;
    /// A restored machine's GIC and ITS are set back before its devices take
    /// their message routes and their backends their call fds: an MSI the
    /// ITS cannot yet translate is lost (arm-vgic-its.rst, ITS Restore
    /// Sequence: irqfds last).
    pub const CHIPS_BEFORE_DEVICES: bool = true;
    pub const SERIAL_INTERRUPT: u32 = layout::SERIAL_SPI;
    pub const EVENT_INTERRUPT: u32 = line(layout::EVENT_SPI);
    pub const HOTPLUG: u64 = layout::HOTPLUG;
    pub const PROCESSORS: u64 = layout::PROCESSORS;
    const COMEBACK_INTERRUPT: u32 = line(layout::COMEBACK_SPI);

    const fn line(spi: u32) -> u32 {
        (KVM_ARM_IRQ_TYPE_SPI << KVM_ARM_IRQ_TYPE_SHIFT) | (layout::FIRST_SPI + spi)
    }

    /// The route of line `pin`: SPI `pin` of the GIC (irqchip.pin + 32 is
    /// the SPI's id, Documentation/virt/kvm/api.rst, KVM_IRQFD).
    pub fn pin_route(pin: u32) -> kvm_irq_routing_entry {
        let mut entry = kvm_irq_routing_entry {
            gsi: pin,
            type_: KVM_IRQ_ROUTING_IRQCHIP,
            ..Default::default()
        };
        entry.u.irqchip.irqchip = 0;
        entry.u.irqchip.pin = pin;
        entry
    }

    /// The route of a message interrupt, which the ITS translates by the
    /// device that sends it.
    pub fn message_route(
        gsi: u32,
        low: u32,
        high: u32,
        data: u32,
        device: u32,
    ) -> kvm_irq_routing_entry {
        let mut entry = kvm_irq_routing_entry {
            gsi,
            type_: KVM_IRQ_ROUTING_MSI,
            flags: KVM_MSI_VALID_DEVID,
            ..Default::default()
        };
        entry.u.msi.address_lo = low;
        entry.u.msi.address_hi = high;
        entry.u.msi.data = data;
        entry.u.msi.__bindgen_anon_1.devid = device;
        entry
    }

    pub fn create(vm: &VmFd) -> anyhow::Result<Irqchip> {
        let irqchip = gic::create(vm)?;
        psci::forward(vm)?;
        Ok(irqchip)
    }

    /// Writes the processors the machine is given into the comeback page at
    /// once, and tells it of each change: a machine carried on in the middle
    /// of a resize is told the set this vmm holds, and ends at it.
    pub fn watch(
        presence: &crate::vm::processors::Presence,
        memory: &GuestMemoryMmap,
        vm: &Arc<VmFd>,
    ) {
        if let Err(error) = psci::write(memory, &presence.given_all()) {
            tracing::warn!(%error, "cannot tell the machine which processors it has");
        }
        let (memory, vm) = (memory.clone(), vm.clone());
        presence.watch(Box::new(move |given| psci::tell(&memory, &vm, given)));
    }

    pub fn ready(vm: &VmFd, irqchip: &Irqchip, vcpus: &[VcpuFd]) -> anyhow::Result<()> {
        for (id, vcpu) in vcpus.iter().enumerate() {
            cpu::init(vm, vcpu, id == 0)?;
        }
        gic::ready(irqchip, u8::try_from(vcpus.len())?)
    }

    pub use super::clock::Clock;

    pub fn tell(vm: &VmFd, hotplug: &Hotplug, how: &Boot) -> anyhow::Result<()> {
        hotplug.raise(Event::Generation)?;
        if let Boot::Kernel { .. } = how {
            tell_module(vm)?;
        }
        Ok(())
    }

    pub fn tell_module(vm: &VmFd) -> anyhow::Result<()> {
        vm.set_irq_line(COMEBACK_INTERRUPT, true)?;
        vm.set_irq_line(COMEBACK_INTERRUPT, false)?;
        Ok(())
    }

    pub fn windows(size: u64, room: Room) -> Vec<(u64, u64)> {
        let below = layout::above(size) - layout::top(size);
        [
            (layout::MMIO32, layout::MMIO32_SIZE),
            (layout::top(size), below),
            (layout::mmio64(size, room.memory), layout::MMIO64_SIZE),
        ]
        .into_iter()
        .filter(|(_, length)| *length > 0)
        .collect()
    }

    pub fn host_bridge(_how: &Boot) -> Option<pci::Identity> {
        None
    }

    pub fn assets(size: u64, room: Room) -> u64 {
        layout::assets(size, room.memory)
    }

    pub fn growth(size: u64) -> u64 {
        layout::above(size)
    }

    pub fn bars() -> u64 {
        layout::MMIO32
    }

    pub fn devices(
        _ports: &mut Bus,
        memory: &mut Bus,
        windows: &[(u64, u64)],
        serial: Shared,
        root: &Arc<Mutex<Root>>,
        clock: Arc<Mutex<Clock>>,
        _endings: &UnboundedSender<Ending>,
    ) {
        memory.insert(layout::SERIAL, 8, serial);
        memory.insert(layout::CLOCK, layout::CLOCK_SIZE, clock);
        let (ecam, _) = pci::devices(root);
        memory.insert(layout::ECAM, layout::ECAM_SIZE, ecam);
        for (base, length) in windows.iter().copied() {
            memory.insert(
                base,
                length,
                Arc::new(Mutex::new(Window {
                    root: root.clone(),
                    base,
                })),
            );
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Entry {
        Kernel { entry: u64, tree: u64 },
        Later,
    }

    pub fn firmware_devices(_ports: &mut Bus, _how: &Boot) {}

    pub fn boot(
        memory: &GuestMemoryMmap,
        size: u64,
        cpus: u8,
        room: Room,
        how: &Boot,
        _machine: &str,
    ) -> anyhow::Result<Entry> {
        match how {
            Boot::Kernel {
                kernel,
                command_line,
                initramfs,
            } => {
                let given: Vec<bool> = (0..room.cpus).map(|id| id < cpus).collect();
                psci::write(memory, &given)?;
                let loaded = loading::load(
                    memory,
                    size,
                    room.cpus,
                    &windows(size, room),
                    &loading::Kernel {
                        kernel,
                        command_line,
                        initramfs: initramfs.as_ref(),
                    },
                )?;
                Ok(Entry::Kernel {
                    entry: loaded.entry,
                    tree: loaded.tree,
                })
            }
            Boot::Firmware { .. } => {
                anyhow::bail!("a machine started by firmware runs on x86-64 alone")
            }
        }
    }

    pub fn processor(
        _kvm: &Kvm,
        vcpu: &VcpuFd,
        id: u8,
        _count: u8,
        entry: Entry,
    ) -> anyhow::Result<()> {
        match entry {
            Entry::Kernel { entry, tree } if id == 0 => cpu::registers(vcpu, entry, tree),
            Entry::Kernel { .. } | Entry::Later => Ok(()),
        }
    }
}
