use std::sync::{Arc, Mutex};

use super::bus::{Device, Shared, lock, read_le, write_le};

pub const CONFIG_SIZE: usize = 4096;
pub const SLOTS: usize = 32;
pub const COMMAND: usize = 0x04;
pub const COMMAND_MEMORY: u16 = 1 << 1;
pub const STATUS_CAPABILITIES: u16 = 1 << 4;
pub const BAR0: usize = 0x10;
pub const CAPABILITIES: usize = 0x34;
pub const INTERRUPT_LINE: usize = 0x3c;
pub const CAPABILITY_MSIX: u8 = 0x11;
pub const CAPABILITY_EXPRESS: u8 = 0x10;
pub const CAPABILITY_VENDOR: u8 = 0x09;

pub trait Function: Send {
    fn config_read(&mut self, offset: usize, data: &mut [u8]);
    fn config_write(&mut self, offset: usize, data: &[u8]);
    fn bar(&self) -> Option<(u64, u64)>;
    fn bar_read(&mut self, offset: u64, data: &mut [u8]);
    fn bar_write(&mut self, offset: u64, data: &[u8]);
}

pub struct Config {
    bytes: Box<[u8; CONFIG_SIZE]>,
    writable: Box<[u8; CONFIG_SIZE]>,
    next: usize,
    last: Option<usize>,
}

pub struct Identity {
    pub vendor: u16,
    pub device: u16,
    pub revision: u8,
    pub class: u32,
    pub subsystem_vendor: u16,
    pub subsystem: u16,
}

impl Config {
    pub fn new(identity: &Identity) -> Self {
        let mut config = Self {
            bytes: Box::new([0; CONFIG_SIZE]),
            writable: Box::new([0; CONFIG_SIZE]),
            next: 0x40,
            last: None,
        };
        config.set16(0x00, identity.vendor);
        config.set16(0x02, identity.device);
        config.set32(0x08, (identity.class << 8) | u32::from(identity.revision));
        config.set16(0x2c, identity.subsystem_vendor);
        config.set16(0x2e, identity.subsystem);
        config.set16(0x06, STATUS_CAPABILITIES);
        config.writable(COMMAND, &0x0406u16.to_le_bytes());
        config.writable(INTERRUPT_LINE, &[0xff]);
        config
    }

    pub fn set8(&mut self, offset: usize, value: u8) {
        self.bytes[offset] = value;
    }

    pub fn set16(&mut self, offset: usize, value: u16) {
        self.bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    pub fn set32(&mut self, offset: usize, value: u32) {
        self.bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    pub fn get16(&self, offset: usize) -> u16 {
        u16::from_le_bytes([self.bytes[offset], self.bytes[offset + 1]])
    }

    pub fn get32(&self, offset: usize) -> u32 {
        let mut bytes = [0; 4];
        bytes.copy_from_slice(&self.bytes[offset..offset + 4]);
        u32::from_le_bytes(bytes)
    }

    pub fn writable(&mut self, offset: usize, mask: &[u8]) {
        self.writable[offset..offset + mask.len()].copy_from_slice(mask);
    }

    pub fn capability(&mut self, id: u8, body: &[u8]) -> usize {
        let at = self.next;
        self.bytes[at] = id;
        self.bytes[at + 2..at + 2 + body.len()].copy_from_slice(body);
        match self.last {
            Some(last) => self.bytes[last + 1] = at as u8,
            None => self.bytes[CAPABILITIES] = at as u8,
        }
        self.last = Some(at);
        self.next = (at + 2 + body.len()).next_multiple_of(4);
        at
    }

    pub fn read(&self, offset: usize, data: &mut [u8]) {
        match self.bytes.get(offset..offset + data.len()) {
            Some(bytes) => data.copy_from_slice(bytes),
            None => data.fill(0xff),
        }
    }

    pub fn write(&mut self, offset: usize, data: &[u8]) {
        for (index, byte) in data.iter().enumerate() {
            let at = offset + index;
            if at < CONFIG_SIZE {
                let mask = self.writable[at];
                self.bytes[at] = (self.bytes[at] & !mask) | (byte & mask);
            }
        }
    }
}

pub struct Root {
    functions: Vec<Option<Box<dyn Function>>>,
    address: u32,
}

impl Default for Root {
    fn default() -> Self {
        Self::new()
    }
}

impl Root {
    pub fn new() -> Self {
        Self {
            functions: (0..SLOTS).map(|_| None).collect(),
            address: 0,
        }
    }

    pub fn add(&mut self, function: Box<dyn Function>) -> Option<usize> {
        let slot = (1..SLOTS).find(|slot| self.functions[*slot].is_none())?;
        self.functions[slot] = Some(function);
        Some(slot)
    }

    fn function(&mut self, bus: u64, slot: u64, number: u64) -> Option<&mut Box<dyn Function>> {
        if bus != 0 || number != 0 {
            return None;
        }
        self.functions
            .get_mut(usize::try_from(slot).ok()?)
            .and_then(Option::as_mut)
    }

    fn config_read(&mut self, bus: u64, slot: u64, number: u64, offset: usize, data: &mut [u8]) {
        match self.function(bus, slot, number) {
            Some(function) => function.config_read(offset, data),
            None => data.fill(0xff),
        }
    }

    fn config_write(&mut self, bus: u64, slot: u64, number: u64, offset: usize, data: &[u8]) {
        if let Some(function) = self.function(bus, slot, number) {
            function.config_write(offset, data);
        }
    }

    fn at(&mut self, address: u64) -> Option<(&mut Box<dyn Function>, u64)> {
        self.functions.iter_mut().flatten().find_map(|function| {
            let (base, size) = function.bar()?;
            let offset = address.checked_sub(base)?;
            (offset < size).then_some((function, offset))
        })
    }
}

pub struct Ecam(pub Arc<Mutex<Root>>);

impl Device for Ecam {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let (bus, slot, number, register) = ecam(offset);
        lock(&self.0).config_read(bus, slot, number, register, data);
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        let (bus, slot, number, register) = ecam(offset);
        lock(&self.0).config_write(bus, slot, number, register, data);
    }
}

fn ecam(offset: u64) -> (u64, u64, u64, usize) {
    (
        offset >> 20,
        (offset >> 15) & 0x1f,
        (offset >> 12) & 0x7,
        usize::try_from(offset & 0xfff).unwrap_or(0),
    )
}

pub struct Ports(pub Arc<Mutex<Root>>);

impl Ports {
    fn target(address: u32, offset: u64) -> Option<(u64, u64, u64, usize)> {
        (address & (1 << 31) != 0 && offset >= 4).then(|| {
            let address = u64::from(address);
            (
                (address >> 16) & 0xff,
                (address >> 11) & 0x1f,
                (address >> 8) & 0x7,
                usize::try_from((address & 0xfc) + (offset - 4)).unwrap_or(0),
            )
        })
    }
}

impl Device for Ports {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let mut root = lock(&self.0);
        if offset < 4 {
            let address = root.address.to_le_bytes();
            let start = usize::try_from(offset).unwrap_or(0);
            for (index, byte) in data.iter_mut().enumerate() {
                *byte = address.get(start + index).copied().unwrap_or(0xff);
            }
            return;
        }
        match Self::target(root.address, offset) {
            Some((bus, slot, number, register)) => {
                root.config_read(bus, slot, number, register, data);
            }
            None => data.fill(0xff),
        }
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        let mut root = lock(&self.0);
        if offset < 4 {
            if offset == 0 && data.len() == 4 {
                root.address = read_le(data) as u32;
            }
            return;
        }
        if let Some((bus, slot, number, register)) = Self::target(root.address, offset) {
            root.config_write(bus, slot, number, register, data);
        }
    }
}

pub struct Window {
    pub root: Arc<Mutex<Root>>,
    pub base: u64,
}

impl Device for Window {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let mut root = lock(&self.root);
        match root.at(self.base + offset) {
            Some((function, offset)) => function.bar_read(offset, data),
            None => write_le(data, u64::MAX),
        }
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        let mut root = lock(&self.root);
        if let Some((function, offset)) = root.at(self.base + offset) {
            function.bar_write(offset, data);
        }
    }
}

pub fn devices(root: &Arc<Mutex<Root>>) -> (Shared, Shared) {
    (
        Arc::new(Mutex::new(Ecam(root.clone()))),
        Arc::new(Mutex::new(Ports(root.clone()))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_are_chained_from_the_pointer() {
        let mut config = Config::new(&Identity {
            vendor: 0x1af4,
            device: 0x1042,
            revision: 1,
            class: 0x018000,
            subsystem_vendor: 0x1af4,
            subsystem: 0x40,
        });
        let first = config.capability(CAPABILITY_MSIX, &[0; 10]);
        let second = config.capability(CAPABILITY_VENDOR, &[0; 14]);
        let mut byte = [0];
        config.read(CAPABILITIES, &mut byte);
        assert_eq!(usize::from(byte[0]), first);
        config.read(first + 1, &mut byte);
        assert_eq!(usize::from(byte[0]), second);
        config.read(second + 1, &mut byte);
        assert_eq!(byte[0], 0);
    }

    #[test]
    fn only_writable_bits_change() {
        let mut config = Config::new(&Identity {
            vendor: 1,
            device: 2,
            revision: 0,
            class: 0,
            subsystem_vendor: 0,
            subsystem: 0,
        });
        config.write(0, &[0xff; 4]);
        assert_eq!(config.get16(0), 1);
        config.write(COMMAND, &0xffffu16.to_le_bytes());
        assert_eq!(config.get16(COMMAND), 0x0406);
    }
}
