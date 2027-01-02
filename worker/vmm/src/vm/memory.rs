use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd};
use std::sync::Arc;

use anyhow::Context;
use kvm_bindings::kvm_userspace_memory_region;
use kvm_ioctls::VmFd;
use vhost::VhostUserMemoryRegionInfo;
use virtax_host_module::{Memory, MemoryName};
use vm_memory::mmap::MmapRegion;
use vm_memory::{
    FileOffset, GuestAddress, GuestMemoryBackend, GuestMemoryMmap, GuestMemoryRegion,
    GuestRegionMmap,
};

use super::arch::{self, Stretch};
use super::virtio::mem::{BLOCK, Region};
use crate::assets::Mapping;

#[derive(Debug, Clone)]
pub enum Backing {
    Plain,
    Module(MemoryName),
    File(Arc<File>),
}

impl Backing {
    pub fn keeps_contents(&self) -> bool {
        match self {
            Self::Plain => false,
            Self::Module(_) | Self::File(_) => true,
        }
    }
}

pub fn plain(size: u64) -> anyhow::Result<File> {
    // SAFETY: the name is a valid C string and memfd_create takes no other pointer.
    let fd = unsafe { libc::memfd_create(c"virtax-memory".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error()).context("cannot make the machine's memory");
    }
    // SAFETY: memfd_create returned a new descriptor that nothing else owns.
    let file = unsafe { File::from_raw_fd(fd) };
    file.set_len(size)
        .context("cannot size the machine's memory")?;
    Ok(file)
}

const PAGE: u64 = 4096;

pub enum Giver {
    Punch(Arc<File>),
    Release(Arc<Memory>),
}

/// What a give-back of the whole memory came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Given {
    /// Every part of it was given back: so many bytes.
    Whole(u64),
    /// A stop was asked before the end: the rest is as it was.
    Stopped,
    /// A part could not be given back, and keeps what it held.
    Failed,
}

impl Given {
    /// Whether the memory reads as zeros now, all of it.
    pub fn whole(self) -> bool {
        matches!(self, Self::Whole(_))
    }
}

impl Giver {
    /// Seals the memory taken from the host module, so that nothing more is
    /// laid into it while the machine runs: returns once no write into it is
    /// in flight. Sealing again changes nothing; a memory not of the module
    /// has nothing to seal.
    pub fn seal(&self) -> anyhow::Result<()> {
        if let Self::Release(memory) = self {
            memory
                .seal()
                .context("the machine's memory cannot be sealed before it runs")?;
        }
        Ok(())
    }

    /// Gives back the whole of `whole` bytes from the start, a GiB at a time:
    /// between two, `stop` is asked, and a stop leaves the rest as it is. A
    /// part that cannot be given back ends it too: the rest, and that part,
    /// keep what they held.
    pub fn give_back_whole(&self, whole: u64, stop: impl Fn() -> bool) -> Given {
        const CHUNK: u64 = 1 << 30;
        let mut given = 0;
        let mut offset = 0;
        while offset < whole {
            if stop() {
                return Given::Stopped;
            }
            let length = CHUNK.min(whole - offset);
            let Some(bytes) = self.try_give_back(offset, length) else {
                return Given::Failed;
            };
            given += bytes;
            offset += length;
        }
        Given::Whole(given)
    }

    /// Gives back the whole pages within `length` bytes at `offset`, rounded
    /// inward: a page the range covers only in part keeps its bytes. How
    /// many bytes were given back; 0 where the host would not take them.
    pub fn give_back(&self, offset: u64, length: u64) -> u64 {
        self.try_give_back(offset, length).unwrap_or(0)
    }

    /// As [`Self::give_back`], with none where the host would not take them
    /// back, said as a warning.
    fn try_give_back(&self, offset: u64, length: u64) -> Option<u64> {
        match self {
            Self::Punch(file) => {
                let first = offset.div_ceil(PAGE) * PAGE;
                let end = offset.saturating_add(length) / PAGE * PAGE;
                if end <= first {
                    return Some(0);
                }
                let length = end - first;
                let (Ok(start), Ok(size)) = (i64::try_from(first), i64::try_from(length)) else {
                    return None;
                };
                // SAFETY: fallocate takes an open descriptor and plain numbers.
                let done = unsafe {
                    libc::fallocate(
                        file.as_raw_fd(),
                        libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE,
                        start,
                        size,
                    )
                };
                if done == 0 {
                    Some(length)
                } else {
                    tracing::warn!(error = %std::io::Error::last_os_error(), "cannot give memory back to the host");
                    None
                }
            }
            Self::Release(memory) => {
                let first = offset.div_ceil(PAGE);
                let end = offset.saturating_add(length) / PAGE;
                if end <= first {
                    return Some(0);
                }
                match memory.release(first, end - first) {
                    Ok(pages) => Some(pages * PAGE),
                    Err(error) => {
                        tracing::warn!(%error, "the host module cannot take memory back");
                        None
                    }
                }
            }
        }
    }
}

/// Takes the memory from the host module: open on a module of ABI 2 or
/// later, so that the worker may go on laying the machine's memory into it
/// with write() until the machine first runs ([`Giver::seal`]); plainly,
/// sealed at once, on a module of ABI 1.
fn module(name: &MemoryName, size: u64) -> anyhow::Result<(File, u64, Memory)> {
    let open = matches!(virtax_host_module::module_abi(), Ok(Some(abi)) if abi >= 2);
    let taken = match open {
        true => Memory::take_open(name),
        false => Memory::take(name),
    };
    let memory = taken
        .with_context(|| format!("cannot reach the host module for the memory {name}"))?
        .map_err(|missing| anyhow::anyhow!("the host module has no memory {}", missing.memory))?;
    anyhow::ensure!(
        memory.size().0 >= size,
        "the memory {name} holds {} bytes, less than the machine's {size}",
        memory.size().0
    );
    Ok((memory.file().try_clone()?, memory.size().0, memory))
}

pub struct Made {
    pub guest: GuestMemoryMmap,
    pub growth: Option<Region>,
    pub giver: Arc<Giver>,
}

pub fn make(backing: &Backing, size: u64, more: u64) -> anyhow::Result<Made> {
    let mut more = more;
    let whole = size + more;
    let (file, giver) = match backing {
        Backing::Plain => {
            let file = Arc::new(plain(whole)?);
            (file.clone(), Giver::Punch(file))
        }
        Backing::Module(name) => {
            let (file, held, memory) = module(name, size)?;
            more = more.min((held - size) / BLOCK * BLOCK);
            (Arc::new(file), Giver::Release(Arc::new(memory)))
        }
        Backing::File(file) => {
            let length = file.metadata()?.len();
            anyhow::ensure!(
                length >= whole,
                "the memory's file holds {length} bytes, less than the machine's {whole}"
            );
            (file.clone(), Giver::Punch(file.clone()))
        }
    };
    let giver = Arc::new(giver);
    let growth = (more > 0).then(|| Region {
        at: arch::growth(size),
        size: more,
        file: file.clone(),
        offset: size,
        giver: giver.clone(),
    });
    let stretches = arch::ram(size)
        .into_iter()
        .chain(growth.as_ref().map(|growth| Stretch {
            at: growth.at,
            size: growth.size,
            offset: growth.offset,
        }));
    let regions = stretches
        .map(|Stretch { at, size, offset }| {
            let mapping = MmapRegion::from_file(
                FileOffset::from_arc(file.clone(), offset),
                usize::try_from(size)?,
            )?;
            GuestRegionMmap::new(mapping, GuestAddress(at))
                .context("a stretch of memory does not fit its place")
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(Made {
        guest: GuestMemoryMmap::from_regions(regions)?,
        growth,
        giver,
    })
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

pub struct Shown {
    _mapping: Arc<Mapping>,
}

pub fn show_readonly(
    vm: &VmFd,
    slot: u32,
    mapping: Arc<Mapping>,
    at: u64,
) -> anyhow::Result<Shown> {
    let entry = kvm_userspace_memory_region {
        slot,
        flags: kvm_bindings::KVM_MEM_READONLY,
        guest_phys_addr: at,
        memory_size: mapping.bytes(),
        userspace_addr: mapping.address().addr() as u64,
    };
    // SAFETY: the mapping is kept in Shown, which the machine holds for as long as the VM exists.
    unsafe { vm.set_user_memory_region(entry) }?;
    Ok(Shown { _mapping: mapping })
}

pub fn shared(memory: &GuestMemoryMmap) -> Vec<VhostUserMemoryRegionInfo> {
    memory
        .iter()
        .filter_map(|region| {
            let file = region.file_offset()?;
            Some(VhostUserMemoryRegionInfo {
                guest_phys_addr: region.start_addr().0,
                memory_size: region.len(),
                userspace_addr: region.as_ptr().addr() as u64,
                mmap_offset: file.start(),
                mmap_handle: file.file().as_raw_fd(),
            })
        })
        .collect()
}

#[cfg(test)]
mod give_back_tests {
    use std::os::unix::fs::FileExt;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// A give-back of the whole memory goes a GiB at a time, and a stop
    /// asked between two leaves the rest of it as it was.
    #[test]
    fn a_stop_between_two_gib_leaves_the_rest_of_the_memory_as_it_was() {
        const GIB: u64 = 1 << 30;
        let file = Arc::new(plain(3 * GIB).unwrap());
        for at in [GIB / 2, GIB + GIB / 2, 2 * GIB + GIB / 2] {
            file.write_all_at(&[2], at).unwrap();
        }
        let giver = Giver::Punch(file.clone());
        let asked = AtomicU32::new(0);
        let given = giver.give_back_whole(3 * GIB, || asked.fetch_add(1, Ordering::Relaxed) == 1);
        assert_eq!(
            given,
            Given::Stopped,
            "a stop asked before the second GiB ends it"
        );
        let byte = |at: u64| {
            let mut byte = [9_u8];
            file.read_exact_at(&mut byte, at).unwrap();
            byte[0]
        };
        assert_eq!(byte(GIB / 2), 0, "the first GiB is given back");
        assert_eq!(byte(GIB + GIB / 2), 2, "the rest is as it was");
        assert_eq!(
            giver.give_back_whole(3 * GIB, || false),
            Given::Whole(3 * GIB),
            "with no stop, the whole"
        );
        assert_eq!([byte(GIB + GIB / 2), byte(2 * GIB + GIB / 2)], [0, 0]);
    }

    /// A part of the memory the host will not take back (a file opened to
    /// read alone, which no hole is punched in) ends the give-back as failed,
    /// not as given back: a boot after it is not taken to be over zeros.
    #[test]
    fn a_part_the_host_will_not_take_back_is_a_failed_give_back_not_a_whole_one() {
        const GIB: u64 = 1 << 30;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("memory");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(2 * GIB)
            .unwrap();
        std::fs::write(&path, [2]).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(2 * GIB)
            .unwrap();
        let read_alone = Arc::new(std::fs::File::open(&path).unwrap());
        let giver = Giver::Punch(read_alone.clone());
        let given = giver.give_back_whole(2 * GIB, || false);
        assert_eq!(given, Given::Failed);
        assert!(!given.whole());
        let mut byte = [9_u8];
        read_alone.read_exact_at(&mut byte, 0).unwrap();
        assert_eq!(byte, [2], "what it held is kept");
        assert!(Given::Whole(0).whole() && !Given::Stopped.whole());
    }
}
