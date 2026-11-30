use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

use anyhow::Context;
use linux_loader::loader::KernelLoader;
use linux_loader::loader::bootparam::{boot_e820_entry, boot_params};
use linux_loader::loader::bzimage::BzImage;
use linux_loader::loader::elf::Elf;
use virtax_machine::HostFile;
use vm_memory::{Bytes, GuestAddress, GuestMemoryMmap};

use super::layout;

const RAM: u32 = 1;
const RESERVED: u32 = 2;
const HEADER_MAGIC: u32 = 0x5372_6448;
const LOADED_HIGH: u8 = 0x01;
const CAN_USE_HEAP: u8 = 0x80;
const TYPE_OF_LOADER: u8 = 0xff;
const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];

pub struct Kernel<'a> {
    pub kernel: &'a HostFile,
    pub command_line: &'a str,
    pub initramfs: Option<&'a HostFile>,
}

pub fn load(memory: &GuestMemoryMmap, size: u64, kernel: &Kernel<'_>) -> anyhow::Result<u64> {
    let mut image = File::open(kernel.kernel.as_path())
        .with_context(|| format!("cannot open the kernel {}", kernel.kernel))?;
    let mut magic = [0; 4];
    image
        .read_exact(&mut magic)
        .context("cannot read the kernel")?;
    image.seek(SeekFrom::Start(0))?;
    let elf = magic == ELF_MAGIC;
    let himem = Some(GuestAddress(layout::KERNEL));
    let loaded = if elf {
        Elf::load(memory, None, &mut image, himem)
    } else {
        BzImage::load(memory, None, &mut image, himem)
    }
    .map_err(|error| anyhow::anyhow!("cannot load the kernel {}: {error}", kernel.kernel))?;

    let mut params = boot_params::default();
    match loaded.setup_header {
        Some(header) => params.hdr = header,
        None => {
            params.hdr.boot_flag = 0xaa55;
            params.hdr.header = HEADER_MAGIC;
            params.hdr.kernel_alignment = 0x0100_0000;
        }
    }
    params.hdr.type_of_loader = TYPE_OF_LOADER;
    params.hdr.loadflags |= LOADED_HIGH | CAN_USE_HEAP;
    params.hdr.heap_end_ptr = 0xfe00;

    let line = kernel.command_line.as_bytes();
    anyhow::ensure!(
        line.len() < layout::COMMAND_LINE_MAX,
        "the kernel's command line is longer than {} bytes",
        layout::COMMAND_LINE_MAX - 1
    );
    memory.write_slice(line, GuestAddress(layout::COMMAND_LINE))?;
    memory.write_obj(0u8, GuestAddress(layout::COMMAND_LINE + line.len() as u64))?;
    params.hdr.cmd_line_ptr = layout::COMMAND_LINE as u32;
    params.hdr.cmdline_size = line.len() as u32 + 1;

    let low_end = size.min(layout::LOW_END);
    if let Some(initramfs) = kernel.initramfs {
        let contents = std::fs::read(initramfs.as_path())
            .with_context(|| format!("cannot read the initramfs {initramfs}"))?;
        let ceiling = match params.hdr.initrd_addr_max {
            0 => low_end,
            most => low_end.min(u64::from(most) + 1),
        };
        let at = ceiling
            .checked_sub(contents.len() as u64)
            .map(|at| at & !0xfff)
            .filter(|at| *at > loaded.kernel_end)
            .context("the initramfs does not fit in the machine's memory")?;
        memory.write_slice(&contents, GuestAddress(at))?;
        params.hdr.ramdisk_image = at as u32;
        params.hdr.ramdisk_size = contents.len() as u32;
    }

    let reset = layout::POWER + super::legacy::RESET;
    let [low, high] = reset.to_le_bytes();
    let stub = [
        0xb0,
        super::legacy::RESET_VALUE,
        0xba,
        low,
        high,
        0xee,
        0xf4,
        0xeb,
        0xfd,
    ];
    memory.write_slice(&stub, GuestAddress(layout::RESET_VECTOR))?;

    params.acpi_rsdp_addr = layout::ACPI;
    let mut entries = vec![
        (0, layout::EBDA, RAM),
        (layout::EBDA, layout::KERNEL - layout::EBDA, RESERVED),
        (layout::KERNEL, low_end - layout::KERNEL, RAM),
        (layout::ECAM, layout::ECAM_SIZE, RESERVED),
    ];
    if size > low_end {
        entries.push((layout::HIGH, size - low_end, RAM));
    }
    for (slot, (addr, size, kind)) in params.e820_table.iter_mut().zip(&entries) {
        *slot = boot_e820_entry {
            addr: *addr,
            size: *size,
            r#type: *kind,
        };
    }
    params.e820_entries = entries.len() as u8;
    memory.write_obj(params, GuestAddress(layout::ZERO_PAGE))?;

    Ok(if elf {
        loaded.kernel_load.0
    } else {
        loaded.kernel_load.0 + 0x200
    })
}
