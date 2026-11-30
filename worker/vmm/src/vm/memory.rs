use std::sync::Arc;

use anyhow::Context;
use kvm_bindings::kvm_userspace_memory_region;
use kvm_ioctls::VmFd;
use virtax_host_module::{Memory, MemoryName};
use vm_memory::mmap::MmapRegion;
use vm_memory::{
    FileOffset, GuestAddress, GuestMemoryBackend, GuestMemoryMmap, GuestMemoryRegion,
    GuestRegionMmap,
};

use super::arch::{self, Stretch};

pub fn make(name: Option<&MemoryName>, size: u64) -> anyhow::Result<GuestMemoryMmap> {
    let stretches = arch::ram(size);
    match name {
        None => {
            let ranges: Vec<_> = stretches
                .iter()
                .map(|stretch| Ok((GuestAddress(stretch.at), usize::try_from(stretch.size)?)))
                .collect::<anyhow::Result<_>>()?;
            Ok(GuestMemoryMmap::from_ranges(&ranges)?)
        }
        Some(name) => {
            let memory = Memory::take(name)
                .with_context(|| format!("cannot reach the host module for the memory {name}"))?
                .map_err(|missing| {
                    anyhow::anyhow!("the host module has no memory {}", missing.memory)
                })?;
            anyhow::ensure!(
                memory.size().0 >= size,
                "the memory {name} holds {} bytes, less than the machine's {size}",
                memory.size().0
            );
            let file = Arc::new(memory.file().try_clone()?);
            let regions = stretches
                .iter()
                .map(|Stretch { at, size, offset }| {
                    let mapping = MmapRegion::from_file(
                        FileOffset::from_arc(file.clone(), *offset),
                        usize::try_from(*size)?,
                    )?;
                    GuestRegionMmap::new(mapping, GuestAddress(*at))
                        .context("a stretch of memory does not fit its place")
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            Ok(GuestMemoryMmap::from_regions(regions)?)
        }
    }
}

pub fn register(vm: &VmFd, memory: &GuestMemoryMmap) -> anyhow::Result<()> {
    for (slot, region) in memory.iter().enumerate() {
        let entry = kvm_userspace_memory_region {
            slot: u32::try_from(slot)?,
            flags: 0,
            guest_phys_addr: region.start_addr().0,
            memory_size: region.len(),
            userspace_addr: region.as_ptr().addr() as u64,
        };
        // SAFETY: the region is a live mapping of memory held by the machine for as long as the VM exists.
        unsafe { vm.set_user_memory_region(entry) }?;
    }
    Ok(())
}
