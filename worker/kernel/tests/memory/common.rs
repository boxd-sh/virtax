use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use virtax_host_module::{
    Control, Memory, MemoryLayerName, MemoryName, PAGE, Pages, Region, Storage, Under,
};
use virtax_machine::{Bytes, HostFile};

use crate::mapping::{Address, Mapping};

pub(crate) const PAGES: u64 = 64;

pub(crate) fn layer(name: &str) -> MemoryLayerName {
    MemoryLayerName::try_from(name).expect("the test machine can do this")
}

pub(crate) fn own() -> MemoryLayerName {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let made = MADE.fetch_add(1, Ordering::Relaxed);
    layer(&format!("own-{}-{made}", std::process::id()))
}

pub(crate) fn memory(name: &str) -> MemoryName {
    MemoryName::try_from(name).expect("the test machine can do this")
}

pub(crate) fn base_page(index: u64) -> Vec<u8> {
    let mut page = vec![index as u8 ^ 0x5a; PAGE as usize];
    page[..8].copy_from_slice(&index.to_le_bytes());
    page
}

pub(crate) fn stamped(index: u64, byte: u8) -> Vec<u8> {
    let mut page = base_page(index);
    page[100] = byte;
    page
}

pub(crate) fn pages(runs: &[Pages]) -> Vec<(u64, u64)> {
    runs.iter()
        .map(|run| (run.from.0 / PAGE, run.size.0 / PAGE))
        .collect()
}

pub(crate) struct Base {
    pub(crate) path: PathBuf,
    pub(crate) layer: MemoryLayerName,
}

impl Base {
    pub(crate) fn imported(control: &Control, label: &str, pages: u64) -> Self {
        let run = std::process::id();
        let path = try_directory().join(format!("virtax-{label}-{run}"));
        let bytes: Vec<u8> = (0..pages).flat_map(base_page).collect();
        std::fs::write(&path, &bytes).expect("the test machine can do this");
        let layer = layer(&format!("{label}-{run}"));
        control
            .import(&layer, &HostFile::from(path.clone()))
            .expect("the test machine can do this")
            .expect("the test machine can do this");
        Self { path, layer }
    }

    pub(crate) fn forgotten(self, control: &Control) {
        forgotten(control, [&self.layer]);
        std::fs::remove_file(&self.path).expect("the test machine can do this");
    }
}

pub(crate) fn mapped(
    control: &Control,
    size: u64,
    over: &[MemoryLayerName],
    name: &str,
) -> (Region, Mapping) {
    let region = control
        .create(Bytes(size * PAGE), over, &own())
        .expect("the test machine can do this")
        .expect("the test machine can do this");
    let name = memory(name);
    control
        .map(&region.name, &name, Bytes(0))
        .expect("the test machine can do this")
        .expect("the test machine can do this");
    (
        region,
        Mapping::of(
            Memory::take(&name)
                .expect("the test machine can do this")
                .expect("the test machine can do this"),
        ),
    )
}

pub(crate) fn removed(control: &Control, made: Vec<(Region, Mapping)>) {
    for (region, mapping) in made {
        drop(mapping);
        assert_eq!(
            control
                .remove(&region.name)
                .expect("the test machine can do this"),
            Ok(region.name.clone())
        );
    }
}

pub(crate) fn forgotten<'a>(
    control: &Control,
    layers: impl IntoIterator<Item = &'a MemoryLayerName>,
) {
    for layer in layers {
        assert_eq!(
            control.forget(layer).expect("the test machine can do this"),
            Ok(layer.clone())
        );
    }
}

pub(crate) fn freeze(control: &Control, region: &Region) -> Region {
    let own = own();
    let frozen = control
        .freeze(&region.name, &own)
        .expect("the test machine can do this")
        .expect("the test machine can do this");
    assert_eq!(frozen.chain.own, own);
    frozen
}

pub(crate) fn frozen_layer(region: &Region) -> MemoryLayerName {
    let Some(Under::Shared(frozen)) = region.chain.under.last() else {
        panic!("a frozen layer is shared")
    };
    frozen.clone()
}

pub(crate) fn read_out(storage: &Storage, layer: &MemoryLayerName) -> Vec<(u64, Vec<u8>)> {
    let outgoing = storage
        .outgoing(layer)
        .expect("the test machine can do this")
        .expect("the test machine can do this");
    let mut pages = Vec::new();
    for run in outgoing.pages().expect("the test machine can do this") {
        let mut bytes = vec![0; usize::try_from(run.size.0).expect("the test machine can do this")];
        outgoing
            .read(run.from.0, &mut bytes)
            .expect("the test machine can do this");
        for (offset, page) in bytes.chunks(PAGE as usize).enumerate() {
            pages.push((run.from.0 / PAGE + offset as u64, page.to_vec()));
        }
    }
    pages
}

pub(crate) fn threads() -> usize {
    std::env::var("VIRTAX_TRY_THREADS")
        .ok()
        .and_then(|threads| threads.parse().ok())
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, std::num::NonZero::get))
}

pub(crate) fn try_directory() -> PathBuf {
    PathBuf::from(std::env::var("VIRTAX_TRY_DIR").unwrap_or_else(|_| "/tmp".into()))
}

pub(crate) fn away_directory() -> PathBuf {
    std::env::var_os("VIRTAX_TRY_AWAY_DIR").map_or_else(try_directory, PathBuf::from)
}

pub(crate) fn quiet() -> bool {
    std::env::var_os("VIRTAX_TRY_QUIET").is_some()
}

pub(crate) fn free_memory() -> u64 {
    let meminfo = std::fs::read_to_string("/proc/meminfo").expect("the test machine can do this");
    meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemFree:"))
        .and_then(|value| {
            value
                .trim()
                .trim_end_matches("kB")
                .trim()
                .parse::<u64>()
                .ok()
        })
        .expect("the test machine can do this")
        * 1024
}

pub(crate) fn timed(what: &str, pages: u64, work: impl FnOnce()) {
    let started = std::time::Instant::now();
    work();
    let took = started.elapsed();
    println!(
        "virtax-try: {what}: {pages} faults in {:.1} ms, {:.0} faults/s",
        took.as_secs_f64() * 1000.0,
        pages as f64 / took.as_secs_f64()
    );
}

pub(crate) fn striped(
    threads: usize,
    mappings: &[&Mapping],
    pages: u64,
    each: impl Fn(&Address, u64) + Sync,
) {
    let addresses: Vec<Address> = mappings.iter().map(|mapping| mapping.address()).collect();
    std::thread::scope(|scope| {
        for thread in 0..threads {
            let memory = &addresses[thread % addresses.len()];
            let per_memory = threads.div_ceil(addresses.len()).max(1) as u64;
            let stripe = (thread / addresses.len()) as u64;
            let length = pages.div_ceil(per_memory);
            let each = &each;
            scope.spawn(move || {
                for index in stripe * length..((stripe + 1) * length).min(pages) {
                    each(memory, index);
                }
            });
        }
    });
}
