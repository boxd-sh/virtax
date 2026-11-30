pub const LOW_END: u64 = 0xc000_0000;
pub const HIGH: u64 = 1 << 32;
pub const MMIO32: u64 = 0xc000_0000;
pub const MMIO32_SIZE: u64 = 0x2000_0000;
pub const ECAM: u64 = 0xe000_0000;
pub const ECAM_SIZE: u64 = 1 << 20;
pub const IOAPIC: u64 = 0xfec0_0000;
pub const LAPIC: u64 = 0xfee0_0000;
pub const MMIO64_SIZE: u64 = 64 << 30;
pub const GDT: u64 = 0x500;
pub const IDT: u64 = 0x520;
pub const ZERO_PAGE: u64 = 0x7000;
pub const STACK: u64 = 0x8ff0;
pub const PML4: u64 = 0x9000;
pub const PDPT: u64 = 0xa000;
pub const PD: u64 = 0xb000;
pub const COMMAND_LINE: u64 = 0x20000;
pub const COMMAND_LINE_MAX: usize = 0x10000;
pub const EBDA: u64 = 0x9fc00;
pub const ACPI: u64 = 0xe0000;
pub const ACPI_END: u64 = 0xf_ff00;
pub const RESET_VECTOR: u64 = 0xf_fff0;
pub const KERNEL: u64 = 0x10_0000;
pub const SERIAL: u16 = 0x3f8;
pub const SERIAL_IRQ: u32 = 4;
pub const I8042: u16 = 0x60;
pub const POWER: u16 = 0x600;
pub const CLOCK: u16 = 0x70;
pub const PCI_PORTS: u16 = 0xcf8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stretch {
    pub at: u64,
    pub size: u64,
    pub offset: u64,
}

pub fn ram(size: u64) -> Vec<Stretch> {
    let low = size.min(LOW_END);
    let mut stretches = vec![Stretch {
        at: 0,
        size: low,
        offset: 0,
    }];
    if size > low {
        stretches.push(Stretch {
            at: HIGH,
            size: size - low,
            offset: low,
        });
    }
    stretches
}

pub fn mmio64(size: u64) -> u64 {
    let end = ram(size)
        .last()
        .map_or(HIGH, |stretch| stretch.at + stretch.size)
        .max(HIGH);
    end.next_multiple_of(1 << 30)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_memory_lies_below_the_hole() {
        assert_eq!(
            ram(1 << 30),
            vec![Stretch {
                at: 0,
                size: 1 << 30,
                offset: 0
            }]
        );
        assert_eq!(mmio64(1 << 30), HIGH);
    }

    #[test]
    fn memory_past_the_hole_continues_above_four_gib() {
        let stretches = ram(4 << 30);
        assert_eq!(stretches.len(), 2);
        assert_eq!(
            stretches[1],
            Stretch {
                at: HIGH,
                size: (4 << 30) - LOW_END,
                offset: LOW_END
            }
        );
        assert_eq!(mmio64(4 << 30), 5 << 30);
    }
}
