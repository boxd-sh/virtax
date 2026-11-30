use std::sync::{Arc, Mutex};

pub trait Device: Send {
    fn read(&mut self, offset: u64, data: &mut [u8]);
    fn write(&mut self, offset: u64, data: &[u8]);
}

pub type Shared = Arc<Mutex<dyn Device>>;

struct Range {
    base: u64,
    size: u64,
    device: Shared,
}

#[derive(Default)]
pub struct Bus {
    ranges: Vec<Range>,
}

impl Bus {
    pub fn insert(&mut self, base: u64, size: u64, device: Shared) {
        self.ranges.push(Range { base, size, device });
        self.ranges.sort_by_key(|range| range.base);
    }

    fn find(&self, address: u64) -> Option<(&Range, u64)> {
        let index = self
            .ranges
            .partition_point(|range| range.base <= address)
            .checked_sub(1)?;
        let range = &self.ranges[index];
        let offset = address - range.base;
        (offset < range.size).then_some((range, offset))
    }

    pub fn read(&self, address: u64, data: &mut [u8]) {
        match self.find(address) {
            Some((range, offset)) => lock(&range.device).read(offset, data),
            None => {
                tracing::trace!(address = format_args!("{address:#x}"), "read of nothing");
                data.fill(0xff);
            }
        }
    }

    pub fn write(&self, address: u64, data: &[u8]) {
        match self.find(address) {
            Some((range, offset)) => lock(&range.device).write(offset, data),
            None => {
                tracing::trace!(address = format_args!("{address:#x}"), "write to nothing");
            }
        }
    }
}

pub fn lock<T: ?Sized>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn shared<D: Device + 'static>(device: D) -> Shared {
    Arc::new(Mutex::new(device))
}

pub fn read_le(data: &[u8]) -> u64 {
    let mut bytes = [0; 8];
    let length = data.len().min(8);
    bytes[..length].copy_from_slice(&data[..length]);
    u64::from_le_bytes(bytes)
}

pub fn write_le(data: &mut [u8], value: u64) {
    let length = data.len().min(8);
    data[..length].copy_from_slice(&value.to_le_bytes()[..length]);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo(u64);

    impl Device for Echo {
        fn read(&mut self, offset: u64, data: &mut [u8]) {
            write_le(data, self.0 + offset);
        }
        fn write(&mut self, _offset: u64, data: &[u8]) {
            self.0 = read_le(data);
        }
    }

    #[test]
    fn an_access_reaches_the_device_whose_range_holds_it() {
        let mut bus = Bus::default();
        bus.insert(0x100, 0x10, shared(Echo(1000)));
        bus.insert(0x200, 0x10, shared(Echo(2000)));
        let mut data = [0; 4];
        bus.read(0x105, &mut data);
        assert_eq!(u32::from_le_bytes(data), 1005);
        bus.write(0x200, &7u32.to_le_bytes());
        bus.read(0x201, &mut data);
        assert_eq!(u32::from_le_bytes(data), 8);
        bus.read(0x110, &mut data);
        assert_eq!(data, [0xff; 4]);
        bus.read(0x50, &mut data);
        assert_eq!(data, [0xff; 4]);
    }
}
