pub mod arch;
pub mod bus;
pub mod comeback;
pub mod hotplug;
pub mod interrupts;
pub mod memory;
pub mod pci;
pub mod processors;
pub mod serial;
pub mod vcpu;
pub mod virtio;

use std::fs::OpenOptions;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use kvm_ioctls::{Kvm, VmFd};
use tokio::sync::mpsc::UnboundedSender;
use virtax_machine::{Block, HostFile, Machine, Net};
use vm_memory::GuestMemoryBackend;
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};

use crate::assets::Mapping;
use crate::fitting::{Fittings, Tap};
use crate::proto::saved;
use crate::storage::Storage;
use bus::{Bus, lock};
use hotplug::{Ejected, Hotplug};
use interrupts::Routes;
pub use memory::Backing;
use processors::{Presence, Removed};
use vcpu::{Buses, Gate, Processors, Wanted};
use virtio::mem::{BLOCK, Mem, Plugged};
use virtio::{Backend, Changes, Label, Transport, Windows};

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
    pub assets: Option<Arc<Mapping>>,
    pub out: UnboundedSender<Vec<u8>>,
    pub endings: UnboundedSender<Ending>,
}

pub enum Beginning<'a> {
    Boot,
    Carry(&'a saved::State),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    pub cpus: u8,
    pub memory: u64,
}

impl Room {
    pub fn none(cpus: u8) -> Self {
        Self { cpus, memory: 0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cpus: u32,
    pub memory: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum Unresizable {
    #[error(
        "the machine has no memory to grow into: the memory it was handed holds no more than its size"
    )]
    NoRoom,
    #[error(transparent)]
    Failed(#[from] std::io::Error),
}

pub struct Vm {
    processors: Processors,
    root: Arc<Mutex<pci::Root>>,
    serial: Arc<Mutex<serial::Port>>,
    clock: Arc<Mutex<arch::Clock>>,
    _buses: Arc<Buses>,
    _routes: Arc<Routes>,
    vm: Arc<VmFd>,
    _assets: Option<memory::Shown>,
    host: arch::Host,
    size: u64,
    room: Room,
    connector: virtio::vsock::Connector,
    maker: Arc<Maker>,
    hotplug: Arc<Hotplug>,
    presence: Arc<Presence>,
    memory: Option<(usize, Arc<Plugged>)>,
    told: tokio::sync::watch::Receiver<u64>,
    given: Arc<virtio::balloon::Given>,
    kernel: bool,
}

const BAR: u64 = 0x8000;
pub const EJECT_PATIENCE: std::time::Duration = std::time::Duration::from_secs(10);

pub struct Maker {
    routes: Arc<Routes>,
    windows: Arc<Windows>,
    guest: vm_memory::GuestMemoryMmap,
    root: Arc<Mutex<pci::Root>>,
    cpus: u8,
}

#[derive(Debug, thiserror::Error)]
pub enum Unplugging {
    #[error("the machine has no {0}")]
    Missing(String),
    #[error(transparent)]
    Failed(#[from] std::io::Error),
}

impl Maker {
    fn queues(&self) -> u16 {
        u16::from(self.cpus)
    }

    fn place(&self, slot: usize, label: Label, mut device: Box<dyn Backend>) -> anyhow::Result<()> {
        device.watch(Changes::new({
            let root = Arc::downgrade(&self.root);
            let label = label.clone();
            move || {
                if let Some(root) = root.upgrade() {
                    let mut root = lock(&root);
                    if let Some(slot) = root.slot_of(label.kind, &label.name) {
                        root.config_changed(slot);
                    }
                }
            }
        }));
        let bar = arch::bars() + (u64::try_from(slot)? - 1) * BAR;
        let transport = Transport::new(
            label,
            device,
            self.routes.clone(),
            self.windows.clone(),
            self.guest.clone(),
            bar,
        )?;
        anyhow::ensure!(
            lock(&self.root).place(slot, Box::new(transport)),
            "the PCI slot {slot} is taken"
        );
        Ok(())
    }

    fn add(&self, label: Label, device: Box<dyn Backend>) -> anyhow::Result<usize> {
        let slot = lock(&self.root)
            .free()
            .context("the machine has no free PCI slot")?;
        self.place(slot, label, device)?;
        Ok(slot)
    }

    fn block(
        &self,
        block: &Block,
        file: Option<&HostFile>,
        storage: &Storage,
    ) -> anyhow::Result<(Label, Box<dyn Backend>)> {
        let device: Box<dyn Backend> = match file {
            Some(path) => {
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(path.as_path())
                    .with_context(|| format!("cannot open {path} for the block {}", block.name))?;
                Box::new(virtio::block::Block::new(&block.name, file, self.queues())?)
            }
            None => {
                let lease = storage.attach(&block.volume, &block.name)?;
                Box::new(
                    virtio::vhost_user::VhostUserBlock::new(lease, self.queues()).with_context(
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
        Ok((
            Label {
                kind: saved::Kind::Block,
                name: block.name.to_string(),
            },
            device,
        ))
    }

    fn net(&self, net: &Net, tap: &Tap) -> anyhow::Result<(Label, Box<dyn Backend>)> {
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
            usize::from(self.cpus),
        )
        .with_context(|| {
            format!(
                "cannot open the tap {} for the net {}",
                tap.tap.as_str(),
                net.name
            )
        })?;
        Ok((
            Label {
                kind: saved::Kind::Net,
                name: net.name.to_string(),
            },
            Box::new(device),
        ))
    }
}

fn replace_stale(
    maker: &Maker,
    hotplug: &Hotplug,
    slot: usize,
    net: &Net,
    tap: &Tap,
) -> anyhow::Result<()> {
    let ejected = hotplug.eject(slot, EJECT_PATIENCE)?;
    tracing::info!(net = %net.name, ?ejected, "the net the machine was saved with is gone");
    let (label, device) = maker.net(net, tap)?;
    let new = lock(&maker.root)
        .free_but(slot)
        .context("the machine has no free PCI slot")?;
    maker.place(new, label, device)?;
    hotplug.plugged(new)?;
    tracing::info!(net = %net.name, address = %net.address, slot = new, "the net is plugged in again under its new address");
    Ok(())
}

fn present(state: &saved::State) -> Vec<usize> {
    if state.present.is_empty() {
        (0..state.processors.len()).collect()
    } else {
        state
            .present
            .iter()
            .map(|id| usize::try_from(*id).unwrap_or(usize::MAX))
            .collect()
    }
}

fn fits(state: &saved::State, most: u8, memory: &Backing) -> anyhow::Result<()> {
    anyhow::ensure!(
        state.architecture() == arch::ARCHITECTURE,
        "the state was taken on {:?}, and this worker is {:?}",
        state.architecture(),
        arch::ARCHITECTURE
    );
    let present = present(state);
    anyhow::ensure!(
        present.len() == state.processors.len() && !present.is_empty(),
        "the state names {} processors and holds {}",
        present.len(),
        state.processors.len()
    );
    anyhow::ensure!(
        present.iter().all(|id| *id < usize::from(most)),
        "the state is of a machine with processors up to {}, and this one has at most {most}",
        present.iter().max().copied().unwrap_or(0) + 1
    );
    anyhow::ensure!(
        memory.keeps_contents(),
        "a machine carries on from a state only in memory that holds what it had then, and plain memory starts empty"
    );
    Ok(())
}

fn reached(state: &saved::State) -> anyhow::Result<Room> {
    let possible = match state.possible {
        0 => present(state)
            .into_iter()
            .max()
            .map_or(state.processors.len(), |last| last + 1),
        possible => usize::try_from(possible)?,
    };
    let cpus = u8::try_from(possible)
        .ok()
        .filter(|cpus| *cpus > 0)
        .context("the state's machine has 1 to 255 processors")?;
    Ok(Room {
        cpus,
        memory: state.growth,
    })
}

fn room(machine: &Machine, size: u64) -> anyhow::Result<Room> {
    let most = machine.most.cpus.max(machine.cpus);
    let cpus = u8::try_from(most)
        .ok()
        .filter(|cpus| *cpus > 0)
        .context("a machine has 1 to 255 processors")?;
    let memory = machine.most.memory.0.saturating_sub(size) / BLOCK * BLOCK;
    Ok(Room { cpus, memory })
}

impl Vm {
    pub fn start(setup: Setup<'_>, beginning: Beginning<'_>) -> anyhow::Result<Self> {
        Self::start_as(setup, beginning, Wanted::Run)
    }

    pub fn start_paused(setup: Setup<'_>, beginning: Beginning<'_>) -> anyhow::Result<Self> {
        Self::start_as(setup, beginning, Wanted::Pause)
    }

    fn start_as(
        setup: Setup<'_>,
        beginning: Beginning<'_>,
        wanted: Wanted,
    ) -> anyhow::Result<Self> {
        let Setup {
            machine,
            fittings,
            memory: backing,
            storage,
            assets,
            out,
            endings,
        } = setup;
        let (size, queues) = match beginning {
            Beginning::Boot => (
                machine.memory.0,
                u8::try_from(machine.cpus)
                    .ok()
                    .filter(|cpus| *cpus > 0)
                    .context("a machine has 1 to 255 processors")?,
            ),
            Beginning::Carry(state) => (
                state.memory,
                u8::try_from(if state.queues == 0 {
                    state.cpus
                } else {
                    state.queues
                })
                .ok()
                .filter(|cpus| *cpus > 0)
                .context("the state's devices have 1 to 255 queues")?,
            ),
        };
        let mut room = match beginning {
            Beginning::Boot => room(machine, size)?,
            Beginning::Carry(state) => reached(state)?,
        };
        let present: Vec<bool> = match beginning {
            Beginning::Boot => (0..room.cpus).map(|id| id < queues).collect(),
            Beginning::Carry(state) => {
                fits(state, room.cpus, backing)?;
                let present = present(state);
                (0..usize::from(room.cpus))
                    .map(|id| present.contains(&id))
                    .collect()
            }
        };
        let cpus = u8::try_from(present.iter().filter(|present| **present).count())?;
        let kvm = Kvm::new().context("cannot open KVM")?;
        let host = arch::Host::new(&kvm)?;
        let vm = Arc::new(kvm.create_vm().context("cannot create a virtual machine")?);
        arch::create(&vm)?;
        let memory::Made {
            guest,
            growth,
            giver,
        } = memory::make(backing, size, room.memory)?;
        room.memory = growth.as_ref().map_or(0, |growth| growth.size);
        memory::register(&vm, &guest)?;
        match beginning {
            Beginning::Boot => comeback::booted(&guest)?,
            Beginning::Carry(_) => comeback::carried(&guest)?,
        }
        let routes = Arc::new(Routes::new(vm.clone())?);
        let assets = match assets {
            Some(mapping) => {
                let at = arch::assets(size, room);
                let slot = u32::try_from(guest.iter().count())?;
                let bytes = mapping.bytes();
                let shown = memory::show_readonly(&vm, slot, mapping, at)?;
                Some((shown, virtio::pmem::Pmem::new(at, bytes)))
            }
            None => None,
        };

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

        let windows = Arc::new(Windows(arch::windows(size, room)));
        let root = Arc::new(Mutex::new(match arch::host_bridge(&fittings.boot) {
            Some(identity) => pci::Root::with_host_bridge(&identity),
            None => pci::Root::new(),
        }));
        let maker = Arc::new(Maker {
            routes: routes.clone(),
            windows,
            guest: guest.clone(),
            root: root.clone(),
            cpus: queues,
        });
        let add = |label: Label, device: Box<dyn Backend>| -> anyhow::Result<()> {
            maker.add(label, device).map(drop)
        };
        let mut blocks: Vec<_> = machine.blocks.iter().collect();
        blocks.sort_by_key(|block| block.name != machine.boot.block);
        for block in blocks {
            let (label, device) = maker.block(block, fittings.files.get(&block.name), storage)?;
            add(label, device)?;
        }
        for net in &machine.nets {
            let tap = fittings
                .taps
                .get(&net.name)
                .with_context(|| format!("the net {} has no tap", net.name))?;
            let (label, device) = maker.net(net, tap)?;
            add(label, device)?;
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

        let assets = match assets {
            Some((shown, device)) => {
                add(
                    Label {
                        kind: saved::Kind::Assets,
                        name: "assets".to_owned(),
                    },
                    Box::new(device),
                )?;
                Some(shown)
            }
            None => None,
        };

        let (telling, told) = tokio::sync::watch::channel(0u64);
        let memory = match growth {
            Some(region) => {
                let plugged = Arc::new(Plugged::new(region, telling.clone()));
                let slot = maker.add(
                    Label {
                        kind: saved::Kind::Memory,
                        name: "memory".to_owned(),
                    },
                    Box::new(Mem::new(plugged.clone())),
                )?;
                Some((slot, plugged))
            }
            None => None,
        };

        let reporting = match beginning {
            Beginning::Boot => true,
            Beginning::Carry(state) => state
                .devices
                .iter()
                .any(|device| device.kind() == saved::Kind::Balloon),
        };
        let given = Arc::new(virtio::balloon::Given::default());
        if reporting {
            maker.add(
                Label {
                    kind: saved::Kind::Balloon,
                    name: "balloon".to_owned(),
                },
                Box::new(virtio::balloon::Balloon::new(given.clone(), giver.clone())),
            )?;
        }

        let hotplug = Arc::new(Hotplug::new(
            root.clone(),
            vm.clone(),
            arch::EVENT_INTERRUPT,
        ));
        let gate = Arc::new(Gate::new(wanted, present.clone()));
        let presence = Arc::new(Presence::new(gate.clone(), hotplug.clone(), telling));
        let clock = Arc::new(Mutex::new(arch::Clock::default()));
        let mut ports = Bus::default();
        let mut mmio = Bus::default();
        arch::devices(
            &mut ports,
            &mut mmio,
            &maker.windows.0,
            serial.clone(),
            &root,
            clock.clone(),
            &endings,
        );
        arch::firmware_devices(&mut ports, &fittings.boot);
        mmio.insert(
            arch::HOTPLUG,
            hotplug::SIZE,
            Arc::new(Mutex::new(hotplug::Registers(hotplug.clone()))),
        );
        mmio.insert(
            arch::PROCESSORS,
            processors::SIZE,
            Arc::new(Mutex::new(processors::Registers(presence.clone()))),
        );
        let buses = Arc::new(Buses {
            ports,
            memory: mmio,
        });

        let vcpus = match beginning {
            Beginning::Boot => {
                let entry = arch::boot(
                    &guest,
                    size,
                    cpus,
                    room,
                    &fittings.boot,
                    machine.id.as_str(),
                )?;
                (0..room.cpus)
                    .map(|id| {
                        let vcpu = vm.create_vcpu(u64::from(id))?;
                        arch::processor(&kvm, &vcpu, id, room.cpus, entry)?;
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
                let saved: Vec<_> = self::present(state)
                    .into_iter()
                    .zip(&state.processors)
                    .collect();
                (0..room.cpus)
                    .map(|id| {
                        let vcpu = vm.create_vcpu(u64::from(id))?;
                        match saved.iter().find(|(at, _)| *at == usize::from(id)) {
                            Some((_, saved)) => arch::restore_processor(&vcpu, saved, &host)
                                .with_context(|| format!("processor {id}"))?,
                            None => {
                                arch::processor(&kvm, &vcpu, id, room.cpus, arch::Entry::Later)?
                            }
                        }
                        Ok(vcpu)
                    })
                    .collect::<anyhow::Result<Vec<_>>>()?
            }
        };
        let processors = Processors::start(gate, vcpus, buses.clone(), endings)?;
        if let Beginning::Carry(_) = beginning {
            arch::tell(&vm, &hotplug, &fittings.boot)
                .context("cannot tell the machine it was carried on")?;
            let changed: Vec<usize> = lock(&root)
                .stale()
                .into_iter()
                .filter(|(_, label)| label.kind == saved::Kind::Block)
                .map(|(slot, _)| slot)
                .collect();
            if !changed.is_empty() {
                let root = root.clone();
                std::thread::Builder::new()
                    .name("virtax-grown".into())
                    .spawn(move || {
                        for _ in 0..5 {
                            for slot in &changed {
                                lock(&root).config_changed(*slot);
                            }
                            std::thread::sleep(std::time::Duration::from_millis(200));
                        }
                    })?;
            }
            let stale = match fittings.boot {
                crate::fitting::Boot::Firmware { .. } => lock(&root)
                    .stale()
                    .into_iter()
                    .filter(|(_, label)| label.kind == saved::Kind::Net)
                    .collect(),
                crate::fitting::Boot::Kernel { .. } => Vec::new(),
            };
            for (slot, label) in stale {
                let Some(net) = machine
                    .nets
                    .iter()
                    .find(|net| net.name.as_str() == label.name)
                else {
                    continue;
                };
                let Some(tap) = fittings.taps.get(&net.name) else {
                    continue;
                };
                let (maker, hotplug, net, tap) =
                    (maker.clone(), hotplug.clone(), net.clone(), tap.clone());
                std::thread::Builder::new()
                    .name("virtax-replug".into())
                    .spawn(move || {
                        if let Err(error) = replace_stale(&maker, &hotplug, slot, &net, &tap) {
                            tracing::error!(net = %net.name, error = format!("{error:#}"), "cannot plug the net in again");
                        }
                    })?;
            }
        }
        Ok(Self {
            processors,
            root,
            serial,
            clock,
            _buses: buses,
            _routes: routes,
            vm,
            _assets: assets,
            host,
            size,
            room,
            connector,
            maker,
            hotplug,
            presence,
            memory,
            told,
            given,
            kernel: matches!(fittings.boot, crate::fitting::Boot::Kernel { .. }),
        })
    }

    pub fn size(&self) -> Size {
        Size {
            cpus: u32::try_from(self.presence.count()).unwrap_or(u32::MAX),
            memory: self.size
                + self
                    .memory
                    .as_ref()
                    .map_or(0, |(_, plugged)| plugged.plugged()),
        }
    }

    pub fn reach(&self) -> Size {
        Size {
            cpus: u32::from(self.room.cpus),
            memory: self.size + self.room.memory,
        }
    }

    pub fn given_back(&self) -> u64 {
        self.given.bytes()
    }

    pub fn press_power(&self) -> std::io::Result<()> {
        self.hotplug.raise(hotplug::Event::Power)
    }

    pub fn told(&self) -> tokio::sync::watch::Receiver<u64> {
        self.told.clone()
    }

    pub fn resize_processors(&self, cpus: u8) -> std::io::Result<()> {
        let present = self.processors.present();
        let mut count = present.iter().filter(|present| **present).count();
        let wanted = usize::from(cpus);
        if wanted > count {
            for id in (0..present.len()).filter(|id| !present[*id]) {
                if count == wanted {
                    break;
                }
                self.presence.add(id)?;
                count += 1;
            }
        } else {
            for id in (1..present.len()).rev().filter(|id| present[*id]) {
                if count <= wanted.max(1) {
                    break;
                }
                match self.presence.remove(id, EJECT_PATIENCE)? {
                    Removed::ByTheMachine => count -= 1,
                    Removed::Kept => {
                        tracing::warn!(
                            processor = id,
                            "the machine did not give up the processor in time; it keeps it"
                        );
                        break;
                    }
                }
            }
            self.processors.kick();
        }
        Ok(())
    }

    pub fn resize_memory(&self, memory: u64) -> Result<(), Unresizable> {
        let (slot, plugged) = self.memory.as_ref().ok_or(Unresizable::NoRoom)?;
        plugged.request((memory.saturating_sub(self.size) / BLOCK * BLOCK).min(plugged.size()));
        lock(&self.root).config_changed(*slot);
        plugged.settle(EJECT_PATIENCE);
        Ok(())
    }

    pub fn plug_block(
        &self,
        block: &Block,
        file: Option<&HostFile>,
        storage: &Storage,
    ) -> anyhow::Result<()> {
        let (label, device) = self.maker.block(block, file, storage)?;
        let slot = self.maker.add(label, device)?;
        self.hotplug.plugged(slot)?;
        Ok(())
    }

    pub fn plug_net(&self, net: &Net, tap: &Tap) -> anyhow::Result<()> {
        let (label, device) = self.maker.net(net, tap)?;
        let slot = self.maker.add(label, device)?;
        self.hotplug.plugged(slot)?;
        Ok(())
    }

    pub fn unplug(&self, kind: saved::Kind, name: &str) -> Result<Ejected, Unplugging> {
        let slot = lock(&self.maker.root)
            .slot_of(kind, name)
            .ok_or_else(|| Unplugging::Missing(name.to_owned()))?;
        Ok(self.hotplug.eject(slot, EJECT_PATIENCE)?)
    }

    pub fn pause(&self) {
        self.processors.pause();
    }

    pub fn resume(&self) {
        lock(&self.root).thaw();
        if self.kernel
            && let Err(error) = self.tell_resumed()
        {
            tracing::warn!("the machine is resumed without its clock put right: {error:#}");
        }
        self.processors.resume();
    }

    fn tell_resumed(&self) -> anyhow::Result<()> {
        if comeback::resumed(&self.maker.guest)? {
            arch::tell_module(&self.vm).context("cannot tell the machine it was resumed")?;
        }
        Ok(())
    }

    pub fn save(&self) -> anyhow::Result<saved::State> {
        let started = std::time::Instant::now();
        let (devices, pci_address) = {
            let mut root = lock(&self.root);
            (root.save()?, root.address())
        };
        tracing::debug!(took = ?started.elapsed(), "the devices are quiet and saved");
        let present = self.processors.present();
        let processors = self
            .processors
            .vcpus()
            .iter()
            .enumerate()
            .filter(|(id, _)| present.get(*id).copied().unwrap_or(false))
            .map(|(id, vcpu)| {
                arch::save_processor(&lock(vcpu), &self.host)
                    .with_context(|| format!("cannot save processor {id}"))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        tracing::debug!(took = ?started.elapsed(), "the processors are saved");
        Ok(saved::State {
            architecture: arch::ARCHITECTURE.into(),
            cpus: u32::try_from(processors.len())?,
            memory: self.size,
            present: present
                .iter()
                .enumerate()
                .filter(|(_, present)| **present)
                .map(|(id, _)| u32::try_from(id))
                .collect::<Result<_, _>>()?,
            queues: u32::from(self.maker.cpus),
            possible: u32::from(self.room.cpus),
            growth: self.room.memory,
            processors,
            chips: Some(arch::save_chips(&self.vm)?),
            legacy: Some(saved::Legacy {
                serial: Some(lock(&self.serial).save()),
                clock_index: u32::from(lock(&self.clock).index()),
                pci_address,
            }),
            devices,
            assets: String::new(),
        })
    }

    pub fn connector(&self) -> virtio::vsock::Connector {
        self.connector.clone()
    }

    pub fn type_in(&self, bytes: &[u8]) -> usize {
        lock(&self.serial).type_in(bytes)
    }
}

#[cfg(test)]
mod reached {
    use super::*;

    fn state(processors: usize, present: &[u32], possible: u32, growth: u64) -> saved::State {
        saved::State {
            processors: vec![saved::Processor::default(); processors],
            present: present.to_vec(),
            possible,
            growth,
            ..Default::default()
        }
    }

    #[test]
    fn an_old_state_reaches_only_what_it_had() {
        assert_eq!(
            reached(&state(1, &[], 0, 0)).unwrap(),
            Room { cpus: 1, memory: 0 }
        );
        assert_eq!(
            reached(&state(2, &[0, 3], 0, 0)).unwrap(),
            Room { cpus: 4, memory: 0 }
        );
    }

    #[test]
    fn a_new_state_reaches_what_its_machine_could() {
        assert_eq!(
            reached(&state(1, &[0], 4, 3 << 30)).unwrap(),
            Room {
                cpus: 4,
                memory: 3 << 30
            }
        );
    }
}
