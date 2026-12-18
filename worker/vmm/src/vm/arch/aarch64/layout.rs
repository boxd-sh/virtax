pub const GIC_DISTRIBUTOR: u64 = 0x0800_0000;
pub const GIC_DISTRIBUTOR_SIZE: u64 = 0x1_0000;
pub const GIC_ITS: u64 = 0x0802_0000;
pub const GIC_ITS_SIZE: u64 = 0x2_0000;
pub const SERIAL: u64 = 0x0900_0000;
pub const SERIAL_SIZE: u64 = 0x1000;
pub const CLOCK: u64 = 0x0901_0000;
pub const CLOCK_SIZE: u64 = 0x1000;
pub const GIC_REDISTRIBUTORS: u64 = 0x0a00_0000;
pub const GIC_REDISTRIBUTOR_SIZE: u64 = 0x2_0000;
pub const GIC_REDISTRIBUTORS_END: u64 = 0x0c00_0000;
pub const ECAM: u64 = 0x3000_0000;
pub const ECAM_SIZE: u64 = 1 << 20;
pub const HOTPLUG: u64 = ECAM + ECAM_SIZE;
pub const PROCESSORS: u64 = HOTPLUG + 0x1000;
pub const MMIO32: u64 = 0x4000_0000;
pub const MMIO32_SIZE: u64 = 0x2000_0000;
pub const RAM: u64 = 0x8000_0000;
pub const COMEBACK: u64 = RAM;
pub const GENERATION: u64 = RAM + 0x1000;
pub const RESERVED_SIZE: u64 = 0x2000;
pub const KERNEL_ALIGN: u64 = 2 << 20;
pub const KERNEL: u64 = RAM + KERNEL_ALIGN;
pub const DEVICE_TREE_MAX: u64 = 2 << 20;
pub const MMIO64_SIZE: u64 = 64 << 30;

pub const SERIAL_SPI: u32 = 1;
pub const EVENT_SPI: u32 = 2;
pub const COMEBACK_SPI: u32 = 3;
pub const CLOCK_SPI: u32 = 4;
pub const FIRST_SPI: u32 = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stretch {
    pub at: u64,
    pub size: u64,
    pub offset: u64,
}

pub fn ram(size: u64) -> Vec<Stretch> {
    vec![Stretch {
        at: RAM,
        size,
        offset: 0,
    }]
}

pub fn top(size: u64) -> u64 {
    RAM + size
}

pub fn above(size: u64) -> u64 {
    top(size).next_multiple_of(1 << 30)
}

pub fn mmio64(size: u64, more: u64) -> u64 {
    (above(size) + more).next_multiple_of(1 << 30)
}

pub fn assets(size: u64, more: u64) -> u64 {
    mmio64(size, more) + MMIO64_SIZE
}

pub fn device_tree(size: u64) -> u64 {
    top(size) - DEVICE_TREE_MAX
}

pub const fn redistributors(cpus: u8) -> u64 {
    GIC_REDISTRIBUTOR_SIZE * cpus as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_one_stretch_from_two_gib() {
        assert_eq!(
            ram(1 << 30),
            vec![Stretch {
                at: 1 << 31,
                size: 1 << 30,
                offset: 0
            }]
        );
        assert_eq!(above(1 << 30), 3 << 30);
        assert_eq!(mmio64(1 << 30, 0), 3 << 30);
        assert_eq!(mmio64(1 << 30, 3 << 30), 6 << 30);
        assert_eq!(assets(1 << 30, 0), (3 << 30) + MMIO64_SIZE);
    }

    #[test]
    fn every_processor_has_a_redistributor_below_the_serial_port_s_neighbours() {
        const { assert!(GIC_REDISTRIBUTORS + redistributors(u8::MAX) <= GIC_REDISTRIBUTORS_END) };
        const { assert!(GIC_DISTRIBUTOR + GIC_DISTRIBUTOR_SIZE <= GIC_ITS) };
        const { assert!(GIC_ITS + GIC_ITS_SIZE <= SERIAL) };
        const { assert!(GIC_ITS.is_multiple_of(0x1_0000)) };
        const { assert!(GIC_REDISTRIBUTORS_END <= ECAM) };
        const { assert!(PROCESSORS + 0x1000 <= MMIO32) };
        const { assert!(MMIO32 + MMIO32_SIZE <= RAM) };
    }

    #[test]
    fn the_kernel_follows_the_comeback_pages_on_a_two_mib_boundary() {
        const { assert!(COMEBACK + RESERVED_SIZE <= KERNEL) };
        const { assert!(KERNEL.is_multiple_of(KERNEL_ALIGN)) };
        assert_eq!(device_tree(1 << 30) % 8, 0);
    }
}
