use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::bus::{Device, lock, read_le, write_le};
use super::hotplug::{Event, Hotplug};
use super::vcpu::Gate;

pub const SIZE: u64 = 0x400;
pub const PRESENT: u32 = 1;
pub const INSERTING: u32 = 2;
pub const REMOVING: u32 = 4;
pub const EJECT: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removed {
    ByTheMachine,
    Kept,
}

type Watch = Box<dyn Fn(&[bool]) + Send + Sync>;

pub struct Presence {
    watch: std::sync::OnceLock<Watch>,
    flags: Mutex<Vec<u32>>,
    changing: Condvar,
    gate: Arc<Gate>,
    hotplug: Arc<Hotplug>,
    told: tokio::sync::watch::Sender<u64>,
}

impl Presence {
    pub fn new(
        gate: Arc<Gate>,
        hotplug: Arc<Hotplug>,
        told: tokio::sync::watch::Sender<u64>,
    ) -> Self {
        let flags = gate
            .present()
            .iter()
            .map(|present| if *present { PRESENT } else { 0 })
            .collect();
        Self {
            watch: std::sync::OnceLock::new(),
            flags: Mutex::new(flags),
            changing: Condvar::new(),
            gate,
            hotplug,
            told,
        }
    }

    /// Has `watch` told the processors the machine is given, each time they
    /// change: on a host where the machine learns them so.
    pub fn watch(&self, watch: Watch) {
        let _ = self.watch.set(watch);
    }

    fn changed(&self) {
        if let Some(watch) = self.watch.get() {
            watch(&self.given_all());
        }
    }

    /// Each processor, whether the machine is given it.
    pub fn given_all(&self) -> Vec<bool> {
        lock(&self.flags)
            .iter()
            .map(|flags| flags & PRESENT != 0 && flags & REMOVING == 0)
            .collect()
    }

    /// Whether processor `id` is the machine's and not being taken away.
    pub fn given(&self, id: usize) -> bool {
        self.read(id) & (PRESENT | REMOVING) == PRESENT
    }

    pub fn removing(&self, id: usize) -> bool {
        self.read(id) & REMOVING != 0
    }

    /// The machine gave processor `id` up, as an eject says on x86-64.
    pub fn given_up(&self, id: usize) {
        self.write(id, EJECT);
    }

    pub fn count(&self) -> usize {
        lock(&self.flags)
            .iter()
            .filter(|flags| *flags & PRESENT != 0)
            .count()
    }

    pub fn add(&self, id: usize) -> std::io::Result<()> {
        {
            let mut flags = lock(&self.flags);
            let Some(flag) = flags.get_mut(id) else {
                return Ok(());
            };
            *flag = PRESENT | INSERTING;
        }
        self.gate.set_present(id, true);
        self.told.send_modify(|count| *count += 1);
        self.changed();
        self.hotplug.raise(Event::Processors)
    }

    pub fn remove(&self, id: usize, patience: Duration) -> std::io::Result<Removed> {
        {
            let mut flags = lock(&self.flags);
            match flags.get_mut(id) {
                Some(flag) if *flag & PRESENT != 0 => *flag = (*flag & !INSERTING) | REMOVING,
                _ => return Ok(Removed::ByTheMachine),
            }
        }
        self.changed();
        self.hotplug.raise(Event::Processors)?;
        let deadline = Instant::now() + patience;
        let mut flags = lock(&self.flags);
        while flags.get(id).is_some_and(|flag| flag & PRESENT != 0) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                if let Some(flag) = flags.get_mut(id) {
                    *flag &= !REMOVING;
                }
                drop(flags);
                self.changed();
                return Ok(Removed::Kept);
            }
            flags = self
                .changing
                .wait_timeout(flags, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        Ok(Removed::ByTheMachine)
    }

    fn read(&self, id: usize) -> u32 {
        lock(&self.flags).get(id).copied().unwrap_or(0)
    }

    fn write(&self, id: usize, value: u32) {
        let ejected = {
            let mut flags = lock(&self.flags);
            let Some(flag) = flags.get_mut(id) else {
                return;
            };
            *flag &= !(value & (INSERTING | REMOVING));
            let ejected = value & EJECT != 0 && *flag & PRESENT != 0;
            if ejected {
                *flag = 0;
            }
            ejected
        };
        if ejected {
            tracing::info!(processor = id, "the machine gave up a processor");
            self.gate.set_present(id, false);
            self.told.send_modify(|count| *count += 1);
            self.changing.notify_all();
        }
    }
}

pub struct Registers(pub Arc<Presence>);

impl Device for Registers {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let id = usize::try_from(offset / 4).unwrap_or(usize::MAX);
        let value = if offset.is_multiple_of(4) {
            self.0.read(id)
        } else {
            0
        };
        write_le(data, u64::from(value));
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        if offset.is_multiple_of(4) {
            let id = usize::try_from(offset / 4).unwrap_or(usize::MAX);
            self.0.write(id, read_le(data) as u32);
        }
    }
}
