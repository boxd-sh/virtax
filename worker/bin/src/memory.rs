use anyhow::Context;
use virtax_host_module as module;
use virtax_machine::Bytes;

use crate::names::{MemoryLayerName, RegionName};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub name: RegionName,
    pub under: Vec<MemoryLayerName>,
    pub own: MemoryLayerName,
}

/// How a layer to be received is found: made now, or held already from an
/// earlier try, in which case it is filled again whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Received {
    Made,
    HeldAlready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Missing,
    InUse,
}

pub trait Memory: Send + Sync + 'static {
    fn create(
        &self,
        size: u64,
        over: &[MemoryLayerName],
        own: &MemoryLayerName,
    ) -> anyhow::Result<Made>;

    fn map(&self, region: &RegionName, into: &str, at: u64) -> anyhow::Result<()>;

    fn freeze(&self, region: &RegionName, own: &MemoryLayerName) -> anyhow::Result<Made>;

    /// The shared layers `layers`, bottom to top, which lie one on the other
    /// under `region`, made into one named `as_` that takes their place.
    fn merge(
        &self,
        region: &RegionName,
        layers: &[MemoryLayerName],
        as_: &MemoryLayerName,
    ) -> anyhow::Result<Made>;

    fn receive(&self, layer: &MemoryLayerName, size: u64) -> anyhow::Result<Received>;

    fn remove(&self, region: &RegionName) -> anyhow::Result<Outcome>;

    fn forget(&self, layer: &MemoryLayerName) -> anyhow::Result<Outcome>;

    fn held(&self, layer: &MemoryLayerName) -> anyhow::Result<u64>;

    /// The pages of `region`, `size` bytes, written since this was last asked:
    /// runs of (start in the region, bytes).
    fn written(&self, region: &RegionName, size: u64) -> anyhow::Result<Vec<(u64, u64)>> {
        let _ = (region, size);
        Ok(Vec::new())
    }

    /// The pages `layer` has of its own: runs of (start in the region, bytes).
    fn holds(&self, layer: &MemoryLayerName) -> anyhow::Result<Vec<(u64, u64)>> {
        let _ = layer;
        Ok(Vec::new())
    }

    /// The whole memory of a machine, to read pages out of while it runs.
    fn reader(&self, memory: &str) -> anyhow::Result<std::sync::Arc<dyn PagesOut>> {
        let _ = memory;
        Ok(std::sync::Arc::new(Zeros))
    }

    /// The whole memory of a machine, whose regions are `regions` (each its
    /// name, where it starts in the machine's memory, and its size), to read
    /// pages out of while it runs: region by region through the host module
    /// when the module can read a region, else as [`Memory::reader`] does.
    fn reading(
        &self,
        memory: &str,
        regions: &[(RegionName, u64, u64)],
    ) -> anyhow::Result<std::sync::Arc<dyn PagesOut>> {
        let _ = regions;
        self.reader(memory)
    }

    /// Writes `data` into the memory named `memory` at `at`, through this
    /// worker's own mapping of it: what is written becomes the own layer of
    /// the region that lies there.
    fn write(&self, memory: &str, at: u64, data: &[u8]) -> anyhow::Result<()>;

    /// Writes `len` bytes of zeros into the memory named `memory` at `at`.
    fn zero(&self, memory: &str, at: u64, len: u64) -> anyhow::Result<()>;

    /// Lets go of this worker's own mapping of the memory named `memory`.
    fn unmap(&self, memory: &str);
}

/// A machine's memory, read while the machine runs: a page read may be
/// written meanwhile, which the next round's written pages then carry.
pub trait PagesOut: Send + Sync {
    fn read(&self, at: u64, into: &mut [u8]) -> anyhow::Result<()>;

    /// How long reading took since this was last asked, all readers
    /// together.
    fn took(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
}

/// Time spent reading, added up by several readers at once and taken by
/// whoever asks.
#[derive(Default)]
struct Took(std::sync::atomic::AtomicU64);

impl Took {
    fn timed<T>(&self, read: impl FnOnce() -> T) -> T {
        let started = std::time::Instant::now();
        let read = read();
        self.0.fetch_add(
            u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX),
            std::sync::atomic::Ordering::Relaxed,
        );
        read
    }

    fn taken(&self) -> std::time::Duration {
        std::time::Duration::from_nanos(self.0.swap(0, std::sync::atomic::Ordering::Relaxed))
    }
}

/// What reads the pages of one region, whichever layer holds each, while
/// its machine runs: the host module.
pub trait Regions: Send + Sync {
    /// Reads `into.len()` bytes of `region` from `from` into `into` and
    /// answers the runs that are zeros (start in the region, bytes), which it
    /// leaves in `into` as they were; `None` when the module cannot read a
    /// region at all.
    fn read(
        &self,
        region: &RegionName,
        from: u64,
        into: &mut [u8],
    ) -> anyhow::Result<Option<Vec<(u64, u64)>>>;
}

impl Regions for module::Control {
    fn read(
        &self,
        region: &RegionName,
        from: u64,
        into: &mut [u8],
    ) -> anyhow::Result<Option<Vec<(u64, u64)>>> {
        let pages = module::Pages {
            from: Bytes(from),
            size: Bytes(into.len() as u64),
        };
        match module::Control::read(self, &region_name(region)?, pages, into) {
            Ok(Ok(zeros)) => Ok(Some(
                zeros.iter().map(|run| (run.from.0, run.size.0)).collect(),
            )),
            Ok(Err(_)) => Err(anyhow::anyhow!("no such region {region}")),
            Err(error) if error.raw_os_error() == Some(libc::ENOTTY) => Ok(None),
            Err(error) => Err(error).with_context(|| format!("the region {region} is not read")),
        }
    }
}

/// A machine's memory read region by region through the host module, without
/// its vmm, while it runs: what the module names as zeros is made zeros.
pub struct ByRegion<R> {
    regions: R,
    /// Each region: its name, where it starts in the machine's memory, its
    /// size; in order of where they start.
    placed: Vec<(RegionName, u64, u64)>,
    took: Took,
}

impl<R: Regions> ByRegion<R> {
    /// Reads the machine's memory through `regions` when they can read its
    /// first region; `None` when they cannot read a region at all.
    pub fn try_new(regions: R, placed: &[(RegionName, u64, u64)]) -> anyhow::Result<Option<Self>> {
        let mut placed = placed.to_vec();
        placed.sort_by_key(|(_, at, _)| *at);
        let Some((first, _, size)) = placed.first() else {
            return Ok(None);
        };
        let mut page = vec![0u8; usize::try_from(PAGE.min(*size))?];
        if regions.read(first, 0, &mut page)?.is_none() {
            return Ok(None);
        }
        Ok(Some(Self {
            regions,
            placed,
            took: Took::default(),
        }))
    }
}

const PAGE: u64 = 4096;

impl<R: Regions> PagesOut for ByRegion<R> {
    fn read(&self, at: u64, into: &mut [u8]) -> anyhow::Result<()> {
        self.took.timed(|| {
            let mut done = 0usize;
            while done < into.len() {
                let here = at + done as u64;
                let (name, start, size) = self
                    .placed
                    .iter()
                    .find(|(_, start, size)| here >= *start && here - start < *size)
                    .ok_or_else(|| {
                        anyhow::anyhow!("no region of the machine holds its memory at {here}")
                    })?;
                let len = usize::try_from(start + size - here)?.min(into.len() - done);
                let part = &mut into[done..done + len];
                let from = here - start;
                let zeros = self
                    .regions
                    .read(name, from, part)?
                    .ok_or_else(|| anyhow::anyhow!("the host module no longer reads a region"))?;
                for (zero, length) in zeros {
                    let first = usize::try_from(zero.saturating_sub(from))?.min(part.len());
                    let end = first
                        .saturating_add(usize::try_from(length)?)
                        .min(part.len());
                    part[first..end].fill(0);
                }
                done += len;
            }
            Ok(())
        })
    }

    fn took(&self) -> std::time::Duration {
        self.took.taken()
    }
}

/// Memory that is all zeros, for the module's stand-ins.
pub struct Zeros;

impl PagesOut for Zeros {
    fn read(&self, _at: u64, into: &mut [u8]) -> anyhow::Result<()> {
        into.fill(0);
        Ok(())
    }
}

/// A machine's memory taken from the module and mapped to be read only: a
/// read fault is served without anything being written.
pub struct Mapped {
    _taken: module::Memory,
    base: std::ptr::NonNull<u8>,
    size: usize,
    took: Took,
}

// SAFETY: the mapping is read only and lives as long as the struct; reading
// it from several threads at once is what it is for.
unsafe impl Send for Mapped {}
// SAFETY: as above.
unsafe impl Sync for Mapped {}

impl Mapped {
    fn take(memory: &str) -> anyhow::Result<Self> {
        use std::os::fd::AsRawFd;
        let name = module::MemoryName::try_from(memory)?;
        let taken = module::Memory::take(&name)?
            .map_err(|_| anyhow::anyhow!("the host module has no memory named {memory}"))?;
        let size = usize::try_from(taken.size().0)?;
        // SAFETY: a fresh read-only shared mapping of the memory file the module handed out, of its size.
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ,
                libc::MAP_SHARED,
                taken.file().as_raw_fd(),
                0,
            )
        };
        if base == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("the memory {memory} is not mapped to be read"));
        }
        let base = std::ptr::NonNull::new(base.cast::<u8>())
            .ok_or_else(|| anyhow::anyhow!("the memory {memory} is mapped at nothing"))?;
        Ok(Self {
            _taken: taken,
            base,
            size,
            took: Took::default(),
        })
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: the mapping made in take, of this size, unmapped once.
        unsafe { libc::munmap(self.base.as_ptr().cast(), self.size) };
    }
}

impl PagesOut for Mapped {
    fn read(&self, at: u64, into: &mut [u8]) -> anyhow::Result<()> {
        let at = usize::try_from(at)?;
        anyhow::ensure!(
            at.checked_add(into.len())
                .is_some_and(|end| end <= self.size),
            "pages at {at} for {} bytes lie past the memory's {} bytes",
            into.len(),
            self.size
        );
        // SAFETY: the range is inside the read-only mapping, which lives as long as self.
        let from = unsafe { std::slice::from_raw_parts(self.base.as_ptr().add(at), into.len()) };
        self.took.timed(|| into.copy_from_slice(from));
        Ok(())
    }

    fn took(&self) -> std::time::Duration {
        self.took.taken()
    }
}

/// The host module, and this worker's own mappings of memories it writes
/// into.
#[derive(Default)]
pub struct Module {
    mapped: std::sync::Mutex<std::collections::HashMap<String, Writable>>,
}

/// A memory of the host module mapped into this worker, shared and writable.
struct Writable {
    _memory: module::Memory,
    address: usize,
    size: usize,
}

impl Writable {
    fn of(memory: module::Memory) -> anyhow::Result<Self> {
        use std::os::fd::AsRawFd;
        let size = usize::try_from(memory.size().0)?;
        // SAFETY: a shared mapping of the memory's descriptor, which the mapping keeps open as long as it lives.
        let address = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                memory.file().as_raw_fd(),
                0,
            )
        };
        if address == libc::MAP_FAILED {
            anyhow::bail!(
                "the memory is not mapped here: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(Self {
            _memory: memory,
            address: address as usize,
            size,
        })
    }

    fn range(&self, at: u64, len: usize) -> anyhow::Result<*mut u8> {
        let at = usize::try_from(at)?;
        if at.checked_add(len).is_none_or(|end| end > self.size) {
            anyhow::bail!(
                "{len} bytes at {at} lie past the end of the memory ({})",
                self.size
            );
        }
        Ok((self.address + at) as *mut u8)
    }
}

impl Drop for Writable {
    fn drop(&mut self) {
        // SAFETY: the address and size are those mmap gave.
        unsafe { libc::munmap(self.address as *mut libc::c_void, self.size) };
    }
}

impl Module {
    fn with_mapped<T>(
        &self,
        memory: &str,
        each: impl FnOnce(&Writable) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let mut mapped = self.mapped.lock().expect("the mappings are not poisoned");
        if !mapped.contains_key(memory) {
            let name = module::MemoryName::try_from(memory)?;
            let taken = module::Memory::take(&name)?
                .map_err(|_| anyhow::anyhow!("no memory named {memory}"))?;
            mapped.insert(memory.to_owned(), Writable::of(taken)?);
        }
        each(&mapped[memory])
    }
}

fn control() -> anyhow::Result<module::Control> {
    module::Control::open().context("the host module's control device does not open")
}

fn layer(name: &MemoryLayerName) -> anyhow::Result<module::MemoryLayerName> {
    Ok(module::MemoryLayerName::try_from(name.0.as_str())?)
}

fn region_name(name: &RegionName) -> anyhow::Result<module::RegionName> {
    Ok(module::RegionName::try_from(name.0.as_str())?)
}

impl From<module::Region> for Made {
    fn from(region: module::Region) -> Self {
        Self {
            name: region.name.as_str().into(),
            under: region
                .chain
                .under
                .iter()
                .map(|under| match under {
                    module::Under::Provided(name) | module::Under::Shared(name) => {
                        name.as_str().into()
                    }
                })
                .collect(),
            own: region.chain.own.as_str().into(),
        }
    }
}

impl Memory for Module {
    fn create(
        &self,
        size: u64,
        over: &[MemoryLayerName],
        own: &MemoryLayerName,
    ) -> anyhow::Result<Made> {
        let over = over.iter().map(layer).collect::<anyhow::Result<Vec<_>>>()?;
        Ok(control()?.create(Bytes(size), &over, &layer(own)?)??.into())
    }

    fn map(&self, region: &RegionName, into: &str, at: u64) -> anyhow::Result<()> {
        let into = module::MemoryName::try_from(into)?;
        control()?.map(&region_name(region)?, &into, Bytes(at))??;
        Ok(())
    }

    fn freeze(&self, region: &RegionName, own: &MemoryLayerName) -> anyhow::Result<Made> {
        Ok(control()?
            .freeze(&region_name(region)?, &layer(own)?)??
            .into())
    }

    fn merge(
        &self,
        region: &RegionName,
        layers: &[MemoryLayerName],
        as_: &MemoryLayerName,
    ) -> anyhow::Result<Made> {
        let layers = layers
            .iter()
            .map(layer)
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok(control()?
            .merge(&region_name(region)?, &layers, &layer(as_)?)??
            .into())
    }

    fn receive(&self, name: &MemoryLayerName, size: u64) -> anyhow::Result<Received> {
        Ok(match control()?.receive(&layer(name)?, Bytes(size))? {
            Ok(_) => Received::Made,
            Err(module::LayerExists { .. }) => Received::HeldAlready,
        })
    }

    fn remove(&self, region: &RegionName) -> anyhow::Result<Outcome> {
        Ok(match control()?.remove(&region_name(region)?)? {
            Ok(_) => Outcome::Done,
            Err(module::RemoveFailure::NoSuchRegion(_)) => Outcome::Missing,
            Err(module::RemoveFailure::RegionInUse(_)) => Outcome::InUse,
        })
    }

    fn forget(&self, name: &MemoryLayerName) -> anyhow::Result<Outcome> {
        Ok(match control()?.forget(&layer(name)?)? {
            Ok(_) => Outcome::Done,
            Err(module::ForgetFailure::NoSuchLayer(_)) => Outcome::Missing,
            Err(module::ForgetFailure::LayerInUse(_)) => Outcome::InUse,
        })
    }

    fn write(&self, memory: &str, at: u64, data: &[u8]) -> anyhow::Result<()> {
        self.with_mapped(memory, |mapped| {
            let to = mapped.range(at, data.len())?;
            // SAFETY: the range lies inside the live, writable mapping, and the source is a whole slice.
            unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), to, data.len()) };
            Ok(())
        })
    }

    fn zero(&self, memory: &str, at: u64, len: u64) -> anyhow::Result<()> {
        let len = usize::try_from(len)?;
        self.with_mapped(memory, |mapped| {
            let to = mapped.range(at, len)?;
            // SAFETY: the range lies inside the live, writable mapping.
            unsafe { std::ptr::write_bytes(to, 0, len) };
            Ok(())
        })
    }

    fn unmap(&self, memory: &str) {
        self.mapped
            .lock()
            .expect("the mappings are not poisoned")
            .remove(memory);
    }

    fn held(&self, name: &MemoryLayerName) -> anyhow::Result<u64> {
        let runs = control()?
            .holds(&layer(name)?)?
            .map_err(|_| anyhow::anyhow!("no such layer of memory {name}"))?;
        Ok(runs.iter().map(|run| run.size.0).sum())
    }

    fn written(&self, region: &RegionName, size: u64) -> anyhow::Result<Vec<(u64, u64)>> {
        let runs = control()?
            .written(&region_name(region)?, Bytes(size))?
            .map_err(|_| anyhow::anyhow!("no such region {region}"))?;
        Ok(runs.iter().map(|run| (run.from.0, run.size.0)).collect())
    }

    fn holds(&self, name: &MemoryLayerName) -> anyhow::Result<Vec<(u64, u64)>> {
        let runs = control()?
            .holds(&layer(name)?)?
            .map_err(|_| anyhow::anyhow!("no such layer of memory {name}"))?;
        Ok(runs.iter().map(|run| (run.from.0, run.size.0)).collect())
    }

    fn reader(&self, memory: &str) -> anyhow::Result<std::sync::Arc<dyn PagesOut>> {
        Ok(std::sync::Arc::new(Mapped::take(memory)?))
    }

    fn reading(
        &self,
        memory: &str,
        regions: &[(RegionName, u64, u64)],
    ) -> anyhow::Result<std::sync::Arc<dyn PagesOut>> {
        match ByRegion::try_new(control()?, regions)? {
            Some(by_region) => Ok(std::sync::Arc::new(by_region)),
            None => {
                tracing::info!(
                    memory,
                    "the host module does not read a region: the memory is read through a mapping of it"
                );
                self.reader(memory)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// A stand-in for the host module: regions of bytes, where the pages of
    /// zeros are named and left as they were in what is read into.
    struct Fake {
        regions: Vec<(RegionName, Vec<u8>)>,
        reads: Mutex<Vec<(RegionName, u64, usize)>>,
        reads_at_all: bool,
    }

    impl Fake {
        fn new(regions: Vec<(RegionName, Vec<u8>)>) -> Self {
            Self {
                regions,
                reads: Mutex::default(),
                reads_at_all: true,
            }
        }
    }

    impl Regions for Fake {
        fn read(
            &self,
            region: &RegionName,
            from: u64,
            into: &mut [u8],
        ) -> anyhow::Result<Option<Vec<(u64, u64)>>> {
            if !self.reads_at_all {
                return Ok(None);
            }
            self.reads
                .lock()
                .unwrap()
                .push((region.clone(), from, into.len()));
            let bytes = &self
                .regions
                .iter()
                .find(|(name, _)| name == region)
                .ok_or_else(|| anyhow::anyhow!("no such region {region}"))?
                .1;
            let from = usize::try_from(from)?;
            let mut zeros: Vec<(u64, u64)> = Vec::new();
            for (index, page) in bytes[from..from + into.len()]
                .chunks(PAGE as usize)
                .enumerate()
            {
                let at = index * PAGE as usize;
                if page.iter().all(|byte| *byte == 0) {
                    let start = (from + at) as u64;
                    match zeros.last_mut() {
                        Some((first, len)) if *first + *len == start => *len += PAGE,
                        _ => zeros.push((start, PAGE)),
                    }
                } else {
                    into[at..at + page.len()].copy_from_slice(page);
                }
            }
            Ok(Some(zeros))
        }
    }

    fn pages(count: usize, byte: impl Fn(usize) -> u8) -> Vec<u8> {
        (0..count)
            .flat_map(|page| vec![byte(page); PAGE as usize])
            .collect()
    }

    #[test]
    fn a_machines_memory_is_read_region_by_region_where_each_lies() {
        let low = pages(8, |page| page as u8 + 1);
        let high = pages(8, |page| page as u8 + 101);
        let fake = Fake::new(vec![
            ("region-1".into(), low.clone()),
            ("region-2".into(), high.clone()),
        ]);
        let placed = [
            (RegionName::from("region-2"), 8 * PAGE, 8 * PAGE),
            (RegionName::from("region-1"), 0, 8 * PAGE),
        ];
        let reader = ByRegion::try_new(fake, &placed).unwrap().unwrap();
        let mut into = vec![0u8; (6 * PAGE) as usize];
        reader.read(5 * PAGE, &mut into).unwrap();
        assert_eq!(&into[..(3 * PAGE) as usize], &low[(5 * PAGE) as usize..]);
        assert_eq!(&into[(3 * PAGE) as usize..], &high[..(3 * PAGE) as usize]);
        assert_eq!(
            reader.regions.reads.lock().unwrap()[1..],
            [
                ("region-1".into(), 5 * PAGE, (3 * PAGE) as usize),
                ("region-2".into(), 0, (3 * PAGE) as usize),
            ],
            "a read across two regions asks each for its own part, from its own start"
        );
        assert!(
            reader.read(16 * PAGE, &mut [0u8; 4096]).is_err(),
            "memory no region holds is not read"
        );
    }

    #[test]
    fn the_runs_the_module_names_as_zeros_are_zeros_whatever_was_in_the_buffer() {
        let bytes = pages(16, |page| if page % 3 == 1 { 0 } else { 0x5a });
        let fake = Fake::new(vec![("region-1".into(), bytes.clone())]);
        let reader = ByRegion::try_new(fake, &[("region-1".into(), 0, 16 * PAGE)])
            .unwrap()
            .unwrap();
        let mut into = vec![0xeeu8; (16 * PAGE) as usize];
        reader.read(0, &mut into).unwrap();
        assert_eq!(into, bytes);
    }

    #[test]
    fn a_module_that_does_not_read_regions_leaves_the_reading_to_the_mapping() {
        let mut fake = Fake::new(vec![("region-1".into(), pages(1, |_| 1))]);
        fake.reads_at_all = false;
        assert!(
            ByRegion::try_new(fake, &[("region-1".into(), 0, PAGE)])
                .unwrap()
                .is_none()
        );
        let fake = Fake::new(Vec::new());
        assert!(
            ByRegion::try_new(fake, &[]).unwrap().is_none(),
            "a machine with no regions is not read by region"
        );
    }

    #[test]
    fn readers_on_several_threads_read_disjoint_runs_as_one_would_and_say_how_long_they_took() {
        let bytes = pages(256, |page| (page % 251) as u8);
        let fake = Fake::new(vec![("region-1".into(), bytes.clone())]);
        let reader = ByRegion::try_new(fake, &[("region-1".into(), 0, 256 * PAGE)])
            .unwrap()
            .unwrap();
        let _ = reader.took();
        let mut image = vec![0u8; bytes.len()];
        std::thread::scope(|scope| {
            for (index, part) in image.chunks_mut((32 * PAGE) as usize).enumerate() {
                let reader = &reader;
                scope.spawn(move || {
                    reader
                        .read(index as u64 * 32 * PAGE, part)
                        .expect("the stand-in reads");
                });
            }
        });
        assert_eq!(image, bytes);
        assert!(reader.took() > std::time::Duration::ZERO);
        assert_eq!(
            reader.took(),
            std::time::Duration::ZERO,
            "asking how long reading took starts the count again"
        );
    }
}
