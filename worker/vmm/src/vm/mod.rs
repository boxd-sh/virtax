pub mod arch;
pub mod bus;
pub mod comeback;
pub mod interrupts;
pub mod memory;
pub mod pci;
pub mod serial;
pub mod vcpu;
pub mod virtio;

use std::fs::OpenOptions;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use kvm_ioctls::{Kvm, VmFd};
use tokio::sync::mpsc::UnboundedSender;
use virtax_machine::Machine;
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};

use crate::fitting::Fittings;
use crate::proto::saved;
use crate::storage::Storage;
use bus::{Bus, lock};
use interrupts::Routes;
pub use memory::Backing;
use vcpu::{Buses, Processors};
use virtio::{Backend, Label, Transport, Windows};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending {
    PowerOff,
    Reset,
    Crash(String),
}

pub struct Setup<'a> {
    pub machine: &'a Machine,
    pub fittings: &'a Fittings,
    pub memory: &'a Backing,
    pub storage: &'a Storage,
    pub out: UnboundedSender<Vec<u8>>,
    pub endings: UnboundedSender<Ending>,
}

pub enum Beginning<'a> {
    Boot,
    Carry(&'a saved::State),
}

pub struct Vm {
    processors: Processors,
    root: Arc<Mutex<pci::Root>>,
    serial: Arc<Mutex<serial::Port>>,
    clock: Arc<Mutex<arch::Clock>>,
    _buses: Arc<Buses>,
    _routes: Arc<Routes>,
    vm: Arc<VmFd>,
    host: arch::Host,
    cpus: u8,
    size: u64,
    connector: virtio::vsock::Connector,
}

const BAR: u64 = 0x8000;

fn fits(state: &saved::State, cpus: u8, size: u64, memory: &Backing) -> anyhow::Result<()> {
    anyhow::ensure!(
        state.architecture() == arch::ARCHITECTURE,
        "the state was taken on {:?}, and this worker is {:?}",
        state.architecture(),
        arch::ARCHITECTURE
    );
    anyhow::ensure!(
        state.cpus == u32::from(cpus) && state.processors.len() == usize::from(cpus),
        "the state is of a machine with {} processors, and this one has {cpus}",
        state.cpus
    );
    anyhow::ensure!(
        state.memory == size,
        "the state is of a machine with {} bytes of memory, and this one has {size}",
        state.memory
    );
    anyhow::ensure!(
        memory.keeps_contents(),
        "a machine carries on from a state only in memory that holds what it had then, and plain memory starts empty"
    );
    Ok(())
}

impl Vm {
    pub fn start(setup: Setup<'_>, beginning: Beginning<'_>) -> anyhow::Result<Self> {
        let Setup {
            machine,
            fittings,
            memory: backing,
            storage,
            out,
            endings,
        } = setup;
        let cpus = u8::try_from(machine.cpus)
            .ok()
            .filter(|cpus| *cpus > 0)
            .context("a machine has 1 to 255 processors")?;
        let size = machine.memory.0;
        if let Beginning::Carry(state) = beginning {
            fits(state, cpus, size, backing)?;
        }
        let kvm = Kvm::new().context("cannot open KVM")?;
        let host = arch::Host::new(&kvm)?;
        let vm = Arc::new(kvm.create_vm().context("cannot create a virtual machine")?);
        arch::create(&vm)?;
        let guest = memory::make(backing, size)?;
        memory::register(&vm, &guest)?;
        match beginning {
            Beginning::Boot => comeback::booted(&guest)?,
            Beginning::Carry(_) => comeback::carried(&guest)?,
        }
        let routes = Arc::new(Routes::new(vm.clone())?);

        let interrupt = EventFd::new(EFD_NONBLOCK)?;
        vm.register_irqfd(&interrupt, arch::SERIAL_INTERRUPT)?;
        let port = match beginning {
            Beginning::Boot => serial::Port::new(interrupt, out),
            Beginning::Carry(state) => serial::Port::restore(
                state
                    .legacy
                    .as_ref()
                    .and_then(|legacy| legacy.serial.as_ref())
                    .context("the state has no serial port")?,
                interrupt,
                out,
            )?,
        };
        let serial = Arc::new(Mutex::new(port));

        let windows = Arc::new(Windows(arch::windows(size)));
        let root = Arc::new(Mutex::new(pci::Root::new()));
        let mut bar = arch::bars();
        let queues = u16::from(cpus);
        let mut add = |label: Label, device: Box<dyn Backend>| -> anyhow::Result<()> {
            let transport = Transport::new(
                label,
                device,
                routes.clone(),
                windows.clone(),
                guest.clone(),
                bar,
            )?;
            lock(&root)
                .add(Box::new(transport))
                .context("the machine has no free PCI slot")?;
            bar += BAR;
            Ok(())
        };
        let mut blocks: Vec<_> = machine.blocks.iter().collect();
        blocks.sort_by_key(|block| block.name != machine.boot.block);
        for block in blocks {
            let device: Box<dyn Backend> = match fittings.files.get(&block.name) {
                Some(path) => {
                    let file = OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(path.as_path())
                        .with_context(|| {
                            format!("cannot open {path} for the block {}", block.name)
                        })?;
                    Box::new(virtio::block::Block::new(&block.name, file, queues)?)
                }
                None => {
                    let lease = storage.attach(&block.volume, &block.name)?;
                    Box::new(
                        virtio::vhost_user::VhostUserBlock::new(lease, queues).with_context(
                            || {
                                format!(
                                    "cannot take the block {} from the storage server",
                                    block.name
                                )
                            },
                        )?,
                    )
                }
            };
            add(
                Label {
                    kind: saved::Kind::Block,
                    name: block.name.to_string(),
                },
                device,
            )?;
        }
        for net in &machine.nets {
            let tap = fittings
                .taps
                .get(&net.name)
                .with_context(|| format!("the net {} has no tap", net.name))?;
            let address = net.address.as_str().parse().with_context(|| {
                format!(
                    "the net {} has the address {}, which is not an IPv4 address",
                    net.name, net.address
                )
            })?;
            let device = virtio::net::Net::new(
                virtio::net::mac(address),
                tap.largest.bytes(),
                tap.tap.as_str(),
                usize::from(cpus),
            )
            .with_context(|| {
                format!(
                    "cannot open the tap {} for the net {}",
                    tap.tap.as_str(),
                    net.name
                )
            })?;
            add(
                Label {
                    kind: saved::Kind::Net,
                    name: net.name.to_string(),
                },
                Box::new(device),
            )?;
        }
        let vsock = virtio::vsock::Vsock::new().context("cannot make the machine's vsock")?;
        let connector = vsock.connector();
        add(
            Label {
                kind: saved::Kind::Vsock,
                name: "vsock".to_string(),
            },
            Box::new(vsock),
        )?;

        let clock = Arc::new(Mutex::new(arch::Clock::default()));
        let mut ports = Bus::default();
        let mut mmio = Bus::default();
        arch::devices(
            &mut ports,
            &mut mmio,
            size,
            serial.clone(),
            &root,
            clock.clone(),
            &endings,
        );
        let buses = Arc::new(Buses {
            ports,
            memory: mmio,
        });

        let vcpus = match beginning {
            Beginning::Boot => {
                let entry = arch::boot(&guest, size, cpus, &fittings.boot)?;
                (0..cpus)
                    .map(|id| {
                        let vcpu = vm.create_vcpu(u64::from(id))?;
                        arch::processor(&kvm, &vcpu, id, cpus, entry)?;
                        Ok(vcpu)
                    })
                    .collect::<anyhow::Result<Vec<_>>>()?
            }
            Beginning::Carry(state) => {
                let legacy = state
                    .legacy
                    .as_ref()
                    .context("the state has no legacy devices")?;
                {
                    let mut root = lock(&root);
                    root.restore(&state.devices)?;
                    root.set_address(legacy.pci_address);
                }
                lock(&clock).set_index(u8::try_from(legacy.clock_index)?);
                arch::restore_chips(
                    &vm,
                    state
                        .chips
                        .as_ref()
                        .context("the state has no interrupt controllers")?,
                )?;
                state
                    .processors
                    .iter()
                    .enumerate()
                    .map(|(id, saved)| {
                        let vcpu = vm.create_vcpu(u64::try_from(id)?)?;
                        arch::restore_processor(&vcpu, saved, &host)
                            .with_context(|| format!("processor {id}"))?;
                        Ok(vcpu)
                    })
                    .collect::<anyhow::Result<Vec<_>>>()?
            }
        };
        let processors = Processors::start(vcpus, buses.clone(), endings)?;
        if let Beginning::Carry(_) = beginning {
            arch::tell(&vm).context("cannot tell the machine it was carried on")?;
        }
        Ok(Self {
            processors,
            root,
            serial,
            clock,
            _buses: buses,
            _routes: routes,
            vm,
            host,
            cpus,
            size,
            connector,
        })
    }

    pub fn pause(&self) {
        self.processors.pause();
    }

    pub fn resume(&self) {
        lock(&self.root).thaw();
        self.processors.resume();
    }

    pub fn save(&self) -> anyhow::Result<saved::State> {
        let started = std::time::Instant::now();
        let (devices, pci_address) = {
            let mut root = lock(&self.root);
            (root.save()?, root.address())
        };
        tracing::debug!(took = ?started.elapsed(), "the devices are quiet and saved");
        let processors = self
            .processors
            .vcpus()
            .iter()
            .enumerate()
            .map(|(id, vcpu)| {
                arch::save_processor(&lock(vcpu), &self.host)
                    .with_context(|| format!("cannot save processor {id}"))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        tracing::debug!(took = ?started.elapsed(), "the processors are saved");
        Ok(saved::State {
            architecture: arch::ARCHITECTURE.into(),
            cpus: u32::from(self.cpus),
            memory: self.size,
            processors,
            chips: Some(arch::save_chips(&self.vm)?),
            legacy: Some(saved::Legacy {
                serial: Some(lock(&self.serial).save()),
                clock_index: u32::from(lock(&self.clock).index()),
                pci_address,
            }),
            devices,
        })
    }

    pub fn connector(&self) -> virtio::vsock::Connector {
        self.connector.clone()
    }

    pub fn type_in(&self, bytes: &[u8]) -> usize {
        lock(&self.serial).type_in(bytes)
    }
}
