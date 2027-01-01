use std::fs::File;

use anyhow::Context;
use linux_loader::loader::KernelLoader;
use linux_loader::loader::elf::start_info::{hvm_memmap_table_entry, hvm_start_info};
use linux_loader::loader::elf::{Elf, PvhBootCapability};
use virtax_machine::HostFile;
use vm_memory::{Bytes, GuestAddress, GuestMemoryMmap};

use super::layout;

const START_MAGIC: u32 = 0x336e_c578;
const START_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ram = 1,
    Reserved = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stretch {
    pub at: u64,
    pub size: u64,
    pub kind: Kind,
}

pub fn memory_map(size: u64) -> Vec<Stretch> {
    let low_end = size.min(layout::LOW_END);
    let mut stretches = vec![
        Stretch {
            at: 0,
            size: layout::EBDA,
            kind: Kind::Ram,
        },
        Stretch {
            at: layout::EBDA,
            size: layout::KERNEL - layout::EBDA,
            kind: Kind::Reserved,
        },
        Stretch {
            at: layout::KERNEL,
            size: low_end - layout::KERNEL,
            kind: Kind::Ram,
        },
        Stretch {
            at: layout::ECAM,
            size: layout::ECAM_SIZE,
            kind: Kind::Reserved,
        },
    ];
    if size > low_end {
        stretches.push(Stretch {
            at: layout::HIGH,
            size: size - low_end,
            kind: Kind::Ram,
        });
    }
    stretches
}

/// What our firmware (OVMF's Cloud Hypervisor build, CLOUDHV.fd) keeps below
/// memory of its own, and may read there before it writes: the start of its
/// MEMFD (CloudHvX64.fdf's [FD.MEMFD] at 0x800000), with its page tables,
/// lock box, GHCBs, the work area at 0x80B000 (whose first byte says which
/// kind of guest it runs in), its secrets and CPUID pages, the PVH pointer
/// and its SEC and PEI temporary memory, up to its PEI volume at 0x820000,
/// which it unpacks before it reads. A boot gives back the whole memory; this
/// is also written over with zeros, since where a layer below holds a state,
/// memory given back reads as that state.
pub const READ_AHEAD: std::ops::Range<u64> = 0x80_0000..0x82_0000;

/// Writes zeros over [`READ_AHEAD`] of a machine of `size` bytes: in its own
/// layer, over whatever a layer below holds there.
fn read_ahead_zeroed(memory: &GuestMemoryMmap, size: u64) -> anyhow::Result<()> {
    if size >= READ_AHEAD.end {
        let zeros = vec![0_u8; usize::try_from(READ_AHEAD.end - READ_AHEAD.start)?];
        memory
            .write_slice(&zeros, GuestAddress(READ_AHEAD.start))
            .context("cannot give the firmware zeros where it reads ahead of writing")?;
    }
    Ok(())
}

pub fn load(memory: &GuestMemoryMmap, size: u64, firmware: &HostFile) -> anyhow::Result<u64> {
    read_ahead_zeroed(memory, size)?;
    let mut image = File::open(firmware.as_path())
        .with_context(|| format!("cannot open the firmware {firmware}"))?;
    let loaded = Elf::load(memory, None, &mut image, Some(GuestAddress(layout::KERNEL)))
        .map_err(|error| anyhow::anyhow!("cannot load the firmware {firmware}: {error}"))?;
    let PvhBootCapability::PvhEntryPresent(entry) = loaded.pvh_boot_cap else {
        anyhow::bail!("the firmware {firmware} has no PVH entry point");
    };
    anyhow::ensure!(
        loaded.kernel_end <= size.min(layout::LOW_END),
        "the firmware {firmware} does not fit in the machine's memory"
    );

    let map = memory_map(size);
    let start = hvm_start_info {
        magic: START_MAGIC,
        version: START_VERSION,
        rsdp_paddr: layout::ACPI,
        memmap_paddr: layout::PVH_MEMORY,
        memmap_entries: u32::try_from(map.len())?,
        ..Default::default()
    };
    memory.write_obj(start, GuestAddress(layout::PVH_START))?;
    let entry_size = std::mem::size_of::<hvm_memmap_table_entry>() as u64;
    for (index, stretch) in map.iter().enumerate() {
        memory.write_obj(
            hvm_memmap_table_entry {
                addr: stretch.at,
                size: stretch.size,
                type_: stretch.kind as u32,
                reserved: 0,
            },
            GuestAddress(layout::PVH_MEMORY + index as u64 * entry_size),
        )?;
    }
    Ok(entry.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The range our firmware reads ahead of writing holds zeros before it
    /// runs, whatever the memory held there; the rest is left as it was.
    #[test]
    fn what_the_firmware_reads_ahead_of_writing_is_zeros() {
        let size: u64 = 64 << 20;
        let memory = vm_memory::GuestMemoryMmap::<()>::from_ranges(&[(
            GuestAddress(0),
            usize::try_from(size).unwrap(),
        )])
        .unwrap();
        let old = vec![2_u8; usize::try_from(size).unwrap()];
        memory.write_slice(&old, GuestAddress(0)).unwrap();
        read_ahead_zeroed(&memory, size).unwrap();
        let mut byte = [0_u8; 1];
        memory
            .read_slice(&mut byte, GuestAddress(0x80_b000))
            .unwrap();
        assert_eq!(byte, [0], "the work area");
        for at in [READ_AHEAD.start, READ_AHEAD.end - 1] {
            memory.read_slice(&mut byte, GuestAddress(at)).unwrap();
            assert_eq!(byte, [0], "{at:#x}");
        }
        for at in [READ_AHEAD.start - 1, READ_AHEAD.end] {
            memory.read_slice(&mut byte, GuestAddress(at)).unwrap();
            assert_eq!(byte, [2], "{at:#x} is left as it was");
        }
        let small =
            vm_memory::GuestMemoryMmap::<()>::from_ranges(&[(GuestAddress(0), 4 << 20)]).unwrap();
        read_ahead_zeroed(&small, 4 << 20).unwrap();
    }

    #[test]
    fn the_firmware_sees_the_same_memory_as_a_kernel() {
        let map = memory_map(4 << 30);
        let ram: u64 = map
            .iter()
            .filter(|stretch| stretch.kind == Kind::Ram)
            .map(|stretch| stretch.size)
            .sum();
        assert_eq!(ram, (4 << 30) - (layout::KERNEL - layout::EBDA));
        assert!(map.iter().all(|stretch| {
            stretch.kind == Kind::Reserved
                || stretch.at + stretch.size <= layout::EBDA
                || stretch.at >= layout::KERNEL
        }));
        assert_eq!(
            map.last(),
            Some(&Stretch {
                at: layout::HIGH,
                size: (4 << 30) - layout::LOW_END,
                kind: Kind::Ram
            })
        );
    }

    #[test]
    fn the_tables_below_1_mib_are_never_ram() {
        for at in [
            layout::ACPI,
            layout::SMBIOS,
            layout::COMEBACK,
            layout::GENERATION,
        ] {
            assert!(
                memory_map(1 << 30)
                    .iter()
                    .any(|stretch| stretch.kind == Kind::Reserved
                        && (stretch.at..stretch.at + stretch.size).contains(&at)),
                "{at:#x} is not reserved"
            );
        }
    }

    #[test]
    fn the_start_info_and_its_map_fit_before_the_zero_page() {
        let end = layout::PVH_MEMORY
            + memory_map(64 << 30).len() as u64
                * std::mem::size_of::<hvm_memmap_table_entry>() as u64;
        assert!(
            layout::PVH_START + std::mem::size_of::<hvm_start_info>() as u64 <= layout::PVH_MEMORY
        );
        assert!(end <= layout::ZERO_PAGE);
    }

    fn elf_with_pvh_entry(entry: u32) -> Vec<u8> {
        let size: u64 = 0x200;
        let mut out = Vec::new();
        out.extend_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1, 0]);
        out.extend_from_slice(&[0; 8]);
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&3u16.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&u64::from(entry).to_le_bytes());
        out.extend_from_slice(&64u64.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        for half in [64u16, 56, 2, 0, 0, 0] {
            out.extend_from_slice(&half.to_le_bytes());
        }
        let program = |kind: u32, offset: u64, length: u64| {
            let mut header = Vec::new();
            header.extend_from_slice(&kind.to_le_bytes());
            header.extend_from_slice(&7u32.to_le_bytes());
            for word in [
                offset,
                layout::KERNEL + offset,
                layout::KERNEL + offset,
                length,
                length,
                4,
            ] {
                header.extend_from_slice(&word.to_le_bytes());
            }
            header
        };
        let note_at = 64 + 2 * 56;
        out.extend(program(1, 0, size));
        out.extend(program(4, note_at, 20));
        for word in [4u32, 4, 18] {
            out.extend_from_slice(&word.to_le_bytes());
        }
        out.extend_from_slice(b"Xen\0");
        out.extend_from_slice(&entry.to_le_bytes());
        out.resize(usize::try_from(size).unwrap(), 0xf4);
        out
    }

    #[test]
    fn the_firmware_starts_at_its_pvh_entry_with_its_start_info() {
        let size = 16 << 20;
        let memory = GuestMemoryMmap::<()>::from_ranges(&[(GuestAddress(0), size)]).unwrap();
        let mut file = tempfile::NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut file, &elf_with_pvh_entry(0x10_01f0)).unwrap();
        let entry = load(
            &memory,
            size as u64,
            &HostFile::from(file.path().to_path_buf()),
        )
        .unwrap();
        assert_eq!(entry, 0x10_01f0);
        let mut magic = [0; 4];
        memory
            .read_slice(&mut magic, GuestAddress(layout::KERNEL))
            .unwrap();
        assert_eq!(magic, [0x7f, b'E', b'L', b'F']);
        let start: hvm_start_info = memory.read_obj(GuestAddress(layout::PVH_START)).unwrap();
        assert_eq!(start.magic, START_MAGIC);
        assert_eq!(start.rsdp_paddr, layout::ACPI);
        assert_eq!(start.memmap_paddr, layout::PVH_MEMORY);
        let map = memory_map(size as u64);
        assert_eq!(start.memmap_entries as usize, map.len());
        let last: hvm_memmap_table_entry = memory
            .read_obj(GuestAddress(
                layout::PVH_MEMORY
                    + (map.len() as u64 - 1) * std::mem::size_of::<hvm_memmap_table_entry>() as u64,
            ))
            .unwrap();
        assert_eq!(
            (last.addr, last.size, last.type_),
            (layout::ECAM, layout::ECAM_SIZE, Kind::Reserved as u32)
        );
    }

    #[test]
    fn a_file_with_no_pvh_entry_is_refused() {
        let memory = GuestMemoryMmap::<()>::from_ranges(&[(GuestAddress(0), 16 << 20)]).unwrap();
        let mut file = tempfile::NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut file, b"not an elf at all").unwrap();
        let error = load(
            &memory,
            16 << 20,
            &HostFile::from(file.path().to_path_buf()),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("cannot load the firmware"));
    }
}
