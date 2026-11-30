pub mod arch;
pub mod bus;
pub mod interrupts;
pub mod memory;
pub mod pci;
pub mod serial;
pub mod vcpu;
pub mod virtio;

use std::fs::OpenOptions;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use kvm_ioctls::Kvm;
use tokio::sync::mpsc::UnboundedSender;
use virtax_machine::Machine;
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};

use crate::fitting::Fittings;
use bus::{Bus, lock};
use interrupts::Routes;
use vcpu::{Buses, Processors};
use virtio::{Transport, Windows};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending {
    PowerOff,
    Reset,
    Crash(String),
}

pub struct Vm {
    processors: Processors,
    serial: Arc<Mutex<serial::Port>>,
    _buses: Arc<Buses>,
    _root: Arc<Mutex<pci::Root>>,
    _routes: Arc<Routes>,
}

const BAR: u64 = 0x8000;

impl Vm {
    pub fn boot(
        machine: &Machine,
        fittings: &Fittings,
        out: UnboundedSender<Vec<u8>>,
        endings: UnboundedSender<Ending>,
    ) -> anyhow::Result<Self> {
        let cpus = u8::try_from(machine.cpus)
            .ok()
            .filter(|cpus| *cpus > 0)
            .context("a machine has 1 to 255 processors")?;
        let size = machine.memory.0;
        let kvm = Kvm::new().context("cannot open KVM")?;
        let vm = Arc::new(kvm.create_vm().context("cannot create a virtual machine")?);
        arch::create(&vm)?;
        let guest = memory::make(fittings.memory.as_ref(), size)?;
        memory::register(&vm, &guest)?;
        let routes = Arc::new(Routes::new(vm.clone())?);

        let interrupt = EventFd::new(EFD_NONBLOCK)?;
        vm.register_irqfd(&interrupt, arch::SERIAL_INTERRUPT)?;
        let serial = Arc::new(Mutex::new(serial::Port::new(interrupt, out)));

        let windows = Arc::new(Windows(arch::windows(size)));
        let root = Arc::new(Mutex::new(pci::Root::new()));
        let mut bar = arch::bars();
        let queues = u16::from(cpus);
        let mut blocks: Vec<_> = machine.blocks.iter().collect();
        blocks.sort_by_key(|block| block.name != machine.boot.block);
        for block in blocks {
            let path = fittings.files.get(&block.name).with_context(|| {
                format!(
                    "the block {} has no file, and blocks from the storage server are not built",
                    block.name
                )
            })?;
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(path.as_path())
                .with_context(|| format!("cannot open {path} for the block {}", block.name))?;
            let device = virtio::block::Block::new(&block.name, file, queues)?;
            let transport = Transport::new(
                Box::new(device),
                routes.clone(),
                windows.clone(),
                guest.clone(),
                bar,
            )?;
            lock(&root)
                .add(Box::new(transport))
                .context("the machine has no free PCI slot")?;
            bar += BAR;
        }
        for net in &machine.nets {
            let tap = fittings
                .taps
                .get(&net.name)
                .with_context(|| format!("the net {} has no tap", net.name))?;
            let device = virtio::net::Net::new(
                virtio::net::mac(machine.name.as_str(), net.name.as_str()),
                tap.as_str(),
                usize::from(cpus),
            )
            .with_context(|| {
                format!(
                    "cannot open the tap {} for the net {}",
                    tap.as_str(),
                    net.name
                )
            })?;
            let transport = Transport::new(
                Box::new(device),
                routes.clone(),
                windows.clone(),
                guest.clone(),
                bar,
            )?;
            lock(&root)
                .add(Box::new(transport))
                .context("the machine has no free PCI slot")?;
            bar += BAR;
        }

        let mut ports = Bus::default();
        let mut mmio = Bus::default();
        arch::devices(&mut ports, &mut mmio, size, serial.clone(), &root, &endings);
        let buses = Arc::new(Buses {
            ports,
            memory: mmio,
        });

        let entry = arch::boot(&guest, size, cpus, &fittings.boot)?;
        let vcpus = (0..cpus)
            .map(|id| {
                let vcpu = vm.create_vcpu(u64::from(id))?;
                arch::processor(&kvm, &vcpu, id, cpus, entry)?;
                Ok(vcpu)
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        let processors = Processors::start(vcpus, buses.clone(), endings)?;
        Ok(Self {
            processors,
            serial,
            _buses: buses,
            _root: root,
            _routes: routes,
        })
    }

    pub fn pause(&self) {
        self.processors.pause();
    }

    pub fn resume(&self) {
        self.processors.resume();
    }

    pub fn type_in(&self, bytes: &[u8]) -> usize {
        lock(&self.serial).type_in(bytes)
    }
}
