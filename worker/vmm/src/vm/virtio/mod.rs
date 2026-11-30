pub mod block;
pub mod net;
pub mod tap;

use std::sync::Arc;

use kvm_ioctls::{IoEventAddress, NoDatamatch};
use virtio_queue::{Queue, QueueT};
use vm_memory::GuestMemoryMmap;
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};

use super::bus::{read_le, write_le};
use super::interrupts::{Msix, Routes};
use super::pci::{self, Config, Function, Identity};

pub const VERSION_1: u64 = 1 << 32;
pub const RING_EVENT_IDX: u64 = 1 << 29;
pub const RING_INDIRECT_DESC: u64 = 1 << 28;
pub const NO_VECTOR: u16 = 0xffff;

const DRIVER_OK: u8 = 4;
const FEATURES_OK: u8 = 8;
const NEEDS_RESET: u8 = 0x40;

const COMMON: u64 = 0x0000;
const COMMON_SIZE: u64 = 0x38;
const ISR: u64 = 0x1000;
const DEVICE: u64 = 0x2000;
const DEVICE_SIZE: u64 = 0x1000;
const NOTIFY: u64 = 0x3000;
const NOTIFY_MULTIPLIER: u32 = 4;
const TABLE: u64 = 0x4000;
const PENDING: u64 = 0x5000;
const BAR_SIZE: u64 = 0x8000;

pub struct Interrupt {
    msix: Arc<Msix>,
    vector: u16,
}

impl Interrupt {
    pub fn trigger(&self) {
        self.msix.trigger(self.vector);
    }

    pub fn event(&self) -> Option<&EventFd> {
        self.msix.event(self.vector)
    }
}

pub struct Active {
    pub queue: Queue,
    pub kick: EventFd,
    pub interrupt: Interrupt,
}

pub struct Activation {
    pub memory: GuestMemoryMmap,
    pub features: u64,
    pub queues: Vec<Option<Active>>,
}

pub trait Backend: Send {
    fn id(&self) -> u16;
    fn class(&self) -> u32;
    fn features(&self) -> u64;
    fn queues(&self) -> u16;
    fn queue_size(&self) -> u16;
    fn read_config(&self, offset: u64, data: &mut [u8]);
    fn activate(&mut self, activation: Activation) -> anyhow::Result<()>;
    fn reset(&mut self);
}

#[derive(Clone, Copy)]
struct Setting {
    size: u16,
    vector: u16,
    enabled: bool,
    desc: u64,
    avail: u64,
    used: u64,
}

pub struct Windows(pub Vec<(u64, u64)>);

impl Windows {
    fn hold(&self, base: u64, size: u64) -> bool {
        self.0
            .iter()
            .any(|(start, length)| base >= *start && base.saturating_add(size) <= start + length)
    }
}

pub struct Transport {
    config: Config,
    msix_at: usize,
    msix: Arc<Msix>,
    routes: Arc<Routes>,
    windows: Arc<Windows>,
    memory: GuestMemoryMmap,
    backend: Box<dyn Backend>,
    notify: Vec<EventFd>,
    registered: Option<u64>,
    device_feature_select: u32,
    driver_feature_select: u32,
    driver_features: u64,
    config_vector: u16,
    status: u8,
    generation: u8,
    queue_select: u16,
    settings: Vec<Setting>,
}

impl Transport {
    pub fn new(
        backend: Box<dyn Backend>,
        routes: Arc<Routes>,
        windows: Arc<Windows>,
        memory: GuestMemoryMmap,
        bar: u64,
    ) -> anyhow::Result<Self> {
        let queues = backend.queues();
        let msix = Arc::new(Msix::new(routes.clone(), queues + 1)?);
        let mut config = Config::new(&Identity {
            vendor: 0x1af4,
            device: 0x1040 + backend.id(),
            revision: 1,
            class: backend.class(),
            subsystem_vendor: 0x1af4,
            subsystem: 0x40,
        });
        config.set32(pci::BAR0, (bar as u32 & 0xffff_fff0) | 0x4);
        config.set32(pci::BAR0 + 4, (bar >> 32) as u32);
        config.writable(
            pci::BAR0,
            &((!(BAR_SIZE as u32 - 1)) & 0xffff_fff0).to_le_bytes(),
        );
        config.writable(pci::BAR0 + 4, &[0xff; 4]);
        let mut body = Vec::new();
        body.extend_from_slice(&(msix.count() - 1).to_le_bytes());
        body.extend_from_slice(&(TABLE as u32).to_le_bytes());
        body.extend_from_slice(&(PENDING as u32).to_le_bytes());
        let msix_at = config.capability(pci::CAPABILITY_MSIX, &body);
        config.writable(msix_at + 3, &[0xc0]);
        for (kind, offset, size) in [
            (1u8, COMMON, COMMON_SIZE),
            (3, ISR, 1),
            (4, DEVICE, DEVICE_SIZE),
        ] {
            config.capability(pci::CAPABILITY_VENDOR, &vendor(kind, offset, size, None));
        }
        config.capability(
            pci::CAPABILITY_VENDOR,
            &vendor(
                2,
                NOTIFY,
                u64::from(queues) * u64::from(NOTIFY_MULTIPLIER),
                Some(NOTIFY_MULTIPLIER),
            ),
        );
        let mut express = vec![0u8; 0x3a];
        express[0..2].copy_from_slice(&(2u16 | (9 << 4)).to_le_bytes());
        config.capability(pci::CAPABILITY_EXPRESS, &express);
        let size = backend.queue_size();
        Ok(Self {
            config,
            msix_at,
            msix,
            routes,
            windows,
            memory,
            notify: (0..queues)
                .map(|_| EventFd::new(EFD_NONBLOCK))
                .collect::<Result<_, _>>()?,
            backend,
            registered: None,
            device_feature_select: 0,
            driver_feature_select: 0,
            driver_features: 0,
            config_vector: NO_VECTOR,
            status: 0,
            generation: 0,
            queue_select: 0,
            settings: vec![
                Setting {
                    size,
                    vector: NO_VECTOR,
                    enabled: false,
                    desc: 0,
                    avail: 0,
                    used: 0,
                };
                usize::from(queues)
            ],
        })
    }

    fn address(&self) -> u64 {
        (u64::from(self.config.get32(pci::BAR0 + 4)) << 32)
            | u64::from(self.config.get32(pci::BAR0) & 0xffff_fff0)
    }

    fn decoding(&self) -> Option<u64> {
        let address = self.address();
        (self.config.get16(pci::COMMAND) & pci::COMMAND_MEMORY != 0
            && self.windows.hold(address, BAR_SIZE))
        .then_some(address)
    }

    fn place_notifications(&mut self) {
        let wanted = self.decoding();
        if wanted == self.registered {
            return;
        }
        let vm = self.routes.vm();
        if let Some(old) = self.registered.take() {
            for (index, event) in self.notify.iter().enumerate() {
                let address = IoEventAddress::Mmio(old + NOTIFY + index as u64 * 4);
                let _ = vm.unregister_ioevent(event, &address, NoDatamatch);
            }
        }
        if let Some(new) = wanted {
            for (index, event) in self.notify.iter().enumerate() {
                let address = IoEventAddress::Mmio(new + NOTIFY + index as u64 * 4);
                if let Err(error) = vm.register_ioevent(event, &address, NoDatamatch) {
                    tracing::warn!(%error, "cannot place a queue's notification");
                }
            }
            self.registered = Some(new);
        }
    }

    fn selected(&mut self) -> Option<&mut Setting> {
        self.settings.get_mut(usize::from(self.queue_select))
    }

    fn read_common(&mut self, offset: u64) -> u64 {
        let features = self.backend.features();
        let queues = self.settings.len() as u64;
        let select = self.queue_select;
        let setting = self.selected().copied();
        match offset {
            0x00 => u64::from(self.device_feature_select),
            0x04 => match self.device_feature_select {
                0 => features & 0xffff_ffff,
                1 => features >> 32,
                _ => 0,
            },
            0x08 => u64::from(self.driver_feature_select),
            0x0c => match self.driver_feature_select {
                0 => self.driver_features & 0xffff_ffff,
                1 => self.driver_features >> 32,
                _ => 0,
            },
            0x10 => u64::from(self.config_vector),
            0x12 => queues,
            0x14 => u64::from(self.status),
            0x15 => u64::from(self.generation),
            0x16 => u64::from(select),
            0x18 => setting.map_or(0, |setting| u64::from(setting.size)),
            0x1a => setting.map_or(u64::from(NO_VECTOR), |setting| u64::from(setting.vector)),
            0x1c => setting.map_or(0, |setting| u64::from(setting.enabled)),
            0x1e => u64::from(select),
            0x20 => setting.map_or(0, |setting| setting.desc),
            0x24 => setting.map_or(0, |setting| setting.desc >> 32),
            0x28 => setting.map_or(0, |setting| setting.avail),
            0x2c => setting.map_or(0, |setting| setting.avail >> 32),
            0x30 => setting.map_or(0, |setting| setting.used),
            0x34 => setting.map_or(0, |setting| setting.used >> 32),
            _ => 0,
        }
    }

    fn write_common(&mut self, offset: u64, value: u64) {
        let low = |old: u64| (old & !0xffff_ffff) | (value & 0xffff_ffff);
        let high = |old: u64| (old & 0xffff_ffff) | (value << 32);
        let vectors = self.msix.count();
        match offset {
            0x00 => self.device_feature_select = value as u32,
            0x08 => self.driver_feature_select = value as u32,
            0x0c => match self.driver_feature_select {
                0 => self.driver_features = low(self.driver_features),
                1 => self.driver_features = high(self.driver_features),
                _ => {}
            },
            0x10 => self.config_vector = vector(value, vectors),
            0x14 => self.set_status(value as u8),
            0x16 => self.queue_select = value as u16,
            0x18 => {
                if let Some(setting) = self.selected() {
                    setting.size = value as u16;
                }
            }
            0x1a => {
                if let Some(setting) = self.selected() {
                    setting.vector = vector(value, vectors);
                }
            }
            0x1c => {
                if let Some(setting) = self.selected() {
                    setting.enabled = value == 1;
                }
            }
            0x20 | 0x24 | 0x28 | 0x2c | 0x30 | 0x34 => {
                if let Some(setting) = self.selected() {
                    let field = match offset {
                        0x20 | 0x24 => &mut setting.desc,
                        0x28 | 0x2c => &mut setting.avail,
                        _ => &mut setting.used,
                    };
                    *field = if offset.is_multiple_of(8) {
                        low(*field)
                    } else {
                        high(*field)
                    };
                }
            }
            _ => {}
        }
    }

    fn set_status(&mut self, status: u8) {
        if status == 0 {
            self.reset();
            return;
        }
        let mut status = status;
        if status & FEATURES_OK != 0 && self.driver_features & !self.backend.features() != 0 {
            status &= !FEATURES_OK;
        }
        let starting = status & DRIVER_OK != 0 && self.status & DRIVER_OK == 0;
        self.status = status;
        if starting && let Err(error) = self.activate() {
            tracing::warn!(error = format!("{error:#}"), "a device cannot start");
            self.status |= NEEDS_RESET;
        }
    }

    fn activate(&mut self) -> anyhow::Result<()> {
        let event_idx = self.driver_features & RING_EVENT_IDX != 0;
        let max = self.backend.queue_size();
        let mut queues = Vec::with_capacity(self.settings.len());
        for (setting, kick) in self.settings.iter().zip(&self.notify) {
            if !setting.enabled {
                queues.push(None);
                continue;
            }
            let mut queue = Queue::new(max)?;
            queue.set_size(setting.size);
            queue.set_desc_table_address(
                Some(setting.desc as u32),
                Some((setting.desc >> 32) as u32),
            );
            queue.set_avail_ring_address(
                Some(setting.avail as u32),
                Some((setting.avail >> 32) as u32),
            );
            queue.set_used_ring_address(
                Some(setting.used as u32),
                Some((setting.used >> 32) as u32),
            );
            queue.set_event_idx(event_idx);
            queue.set_ready(true);
            anyhow::ensure!(
                queue.is_valid(&self.memory),
                "a queue lies outside the machine's memory"
            );
            queues.push(Some(Active {
                queue,
                kick: kick.try_clone()?,
                interrupt: Interrupt {
                    msix: self.msix.clone(),
                    vector: setting.vector,
                },
            }));
        }
        self.backend.activate(Activation {
            memory: self.memory.clone(),
            features: self.driver_features,
            queues,
        })
    }

    fn reset(&mut self) {
        self.backend.reset();
        self.status = 0;
        self.driver_features = 0;
        self.device_feature_select = 0;
        self.driver_feature_select = 0;
        self.config_vector = NO_VECTOR;
        self.queue_select = 0;
        let size = self.backend.queue_size();
        self.settings.fill(Setting {
            size,
            vector: NO_VECTOR,
            enabled: false,
            desc: 0,
            avail: 0,
            used: 0,
        });
    }
}

fn vector(value: u64, count: u16) -> u16 {
    match u16::try_from(value) {
        Ok(vector) if vector < count => vector,
        _ => NO_VECTOR,
    }
}

fn vendor(kind: u8, offset: u64, size: u64, multiplier: Option<u32>) -> Vec<u8> {
    let length: u8 = if multiplier.is_some() { 20 } else { 16 };
    let mut body = vec![length, kind, 0, 0, 0, 0];
    body.extend_from_slice(&(offset as u32).to_le_bytes());
    body.extend_from_slice(&(size as u32).to_le_bytes());
    if let Some(multiplier) = multiplier {
        body.extend_from_slice(&multiplier.to_le_bytes());
    }
    body
}

impl Function for Transport {
    fn config_read(&mut self, offset: usize, data: &mut [u8]) {
        self.config.read(offset, data);
    }

    fn config_write(&mut self, offset: usize, data: &[u8]) {
        self.config.write(offset, data);
        let control = self.msix_at + 2;
        if offset < control + 2 && offset + data.len() > control {
            let flags = self.config.get16(control);
            self.msix
                .set_control(flags & (1 << 15) != 0, flags & (1 << 14) != 0);
        }
        self.place_notifications();
    }

    fn bar(&self) -> Option<(u64, u64)> {
        self.decoding().map(|address| (address, BAR_SIZE))
    }

    fn bar_read(&mut self, offset: u64, data: &mut [u8]) {
        match offset {
            COMMON..0x38 => {
                let value = self.read_common(offset);
                write_le(data, value);
            }
            ISR => write_le(data, 0),
            DEVICE..0x3000 => self.backend.read_config(offset - DEVICE, data),
            TABLE..PENDING => self.msix.read_table(offset - TABLE, data),
            PENDING..BAR_SIZE => self.msix.read_pending(offset - PENDING, data),
            _ => data.fill(0),
        }
    }

    fn bar_write(&mut self, offset: u64, data: &[u8]) {
        let value = read_le(data);
        match offset {
            COMMON..0x38 => self.write_common(offset, value),
            NOTIFY..TABLE => {
                if let Some(event) = self
                    .notify
                    .get(usize::try_from((offset - NOTIFY) / 4).unwrap_or(usize::MAX))
                {
                    let _ = event.write(1);
                }
            }
            TABLE..PENDING => self.msix.write_table(offset - TABLE, data),
            _ => {}
        }
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        self.backend.reset();
        let wanted = self.registered;
        if let Some(old) = wanted {
            for (index, event) in self.notify.iter().enumerate() {
                let address = IoEventAddress::Mmio(old + NOTIFY + index as u64 * 4);
                let _ = self
                    .routes
                    .vm()
                    .unregister_ioevent(event, &address, NoDatamatch);
            }
        }
    }
}
