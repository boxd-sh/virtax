use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::fd::AsRawFd;
use std::path::PathBuf;

use virtax_host_module::{
    Control, ExportFailure, Memory, MemoryLayerName, MemoryName, PAGE, Pages, Region, RegionName,
    Under,
};
use virtax_machine::{Bytes, HostFile};

const PAGES: u64 = 64;

struct Mapping {
    address: *mut u8,
    size: usize,
    _memory: Memory,
}

impl Mapping {
    fn of(memory: Memory) -> Self {
        let size = usize::try_from(memory.size().0).expect("the test machine can do this");
        // SAFETY: a shared mapping of the memory's descriptor, which the mapping keeps open.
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
        assert_ne!(
            address,
            libc::MAP_FAILED,
            "{}",
            std::io::Error::last_os_error()
        );
        Self {
            address: address.cast(),
            size,
            _memory: memory,
        }
    }

    fn page(&self, index: u64) -> &[u8] {
        let offset = usize::try_from(index * PAGE).expect("the test machine can do this");
        assert!(offset < self.size);
        // SAFETY: the page lies inside the live mapping.
        unsafe { std::slice::from_raw_parts(self.address.add(offset), PAGE as usize) }
    }

    fn write(&self, index: u64, byte: u8) {
        let offset = usize::try_from(index * PAGE).expect("the test machine can do this") + 100;
        // SAFETY: the byte lies inside the live, writable mapping.
        unsafe { self.address.add(offset).write_volatile(byte) };
    }

    fn frame(&self, index: u64) -> u64 {
        let first = self.page(index).as_ptr();
        // SAFETY: the byte lies inside the live mapping; reading it faults the page in.
        let _ = unsafe { first.read_volatile() };
        let mut pagemap = File::open("/proc/self/pagemap").expect("the test machine can do this");
        let virtual_page = (self.address as u64 + index * PAGE) / PAGE;
        pagemap
            .seek(SeekFrom::Start(virtual_page * 8))
            .expect("the test machine can do this");
        let mut entry = [0u8; 8];
        pagemap
            .read_exact(&mut entry)
            .expect("the test machine can do this");
        u64::from_le_bytes(entry) & ((1 << 55) - 1)
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: the address and size are those mmap returned.
        unsafe { libc::munmap(self.address.cast(), self.size) };
    }
}

fn base_page(index: u64) -> Vec<u8> {
    let mut page = vec![index as u8 ^ 0x5a; PAGE as usize];
    page[..8].copy_from_slice(&index.to_le_bytes());
    page
}

fn layer(name: &str) -> MemoryLayerName {
    MemoryLayerName::try_from(name).expect("the test machine can do this")
}

fn memory(name: &str) -> MemoryName {
    MemoryName::try_from(name).expect("the test machine can do this")
}

fn own(region: &Region) -> MemoryLayerName {
    region.chain.own.clone()
}

fn pages(runs: &[Pages]) -> Vec<(u64, u64)> {
    runs.iter()
        .map(|run| (run.from.0 / PAGE, run.size.0 / PAGE))
        .collect()
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn layers_share_reads_and_keep_writes_apart() {
    let directory =
        PathBuf::from(std::env::var("VIRTAX_TRY_DIR").unwrap_or_else(|_| "/tmp".into()));
    let run = std::process::id();
    let base_path = directory.join(format!("virtax-base-{run}"));
    let base: Vec<u8> = (0..PAGES).flat_map(base_page).collect();
    std::fs::write(&base_path, &base).unwrap();
    let control = Control::open().unwrap();

    let base_layer = layer(&format!("base-{run}"));
    let base_file = HostFile::from(base_path.clone());
    assert_eq!(
        control.import(&base_layer, &base_file).unwrap(),
        Ok(base_layer.clone())
    );
    assert!(control.import(&base_layer, &base_file).unwrap().is_err());
    let missing = layer(&format!("missing-{run}"));
    assert_eq!(
        control
            .create(Bytes(PAGES * PAGE), std::slice::from_ref(&missing))
            .unwrap()
            .unwrap_err()
            .layer,
        missing
    );

    let first = control
        .create(Bytes(PAGES * PAGE), std::slice::from_ref(&base_layer))
        .unwrap()
        .unwrap();
    assert_eq!(first.chain.under, vec![Under::Provided(base_layer.clone())]);
    println!(
        "virtax-try: region {} is {} over {}",
        first.name,
        own(&first),
        base_layer
    );
    let first_memory = memory(&format!("first-{run}"));
    assert!(
        control
            .map(&first.name, &first_memory, Bytes(0))
            .unwrap()
            .is_ok()
    );
    let nowhere = RegionName::try_from(format!("nowhere-{run}")).unwrap();
    assert!(
        control
            .map(&nowhere, &first_memory, Bytes(0))
            .unwrap()
            .is_err()
    );
    assert!(
        Memory::take(&memory(&format!("unmade-{run}")))
            .unwrap()
            .is_err()
    );

    let mapping = Mapping::of(Memory::take(&first_memory).unwrap().unwrap());
    for index in 0..PAGES {
        assert_eq!(
            mapping.page(index),
            base_page(index),
            "page {index} reads from the base"
        );
    }
    assert_eq!(
        control.written(&first.name, first.size).unwrap().unwrap(),
        vec![]
    );
    println!("virtax-try: all {PAGES} pages read from the base, and none is written");

    let second = control
        .create(Bytes(PAGES * PAGE), std::slice::from_ref(&base_layer))
        .unwrap()
        .unwrap();
    let second_memory = memory(&format!("second-{run}"));
    control
        .map(&second.name, &second_memory, Bytes(0))
        .unwrap()
        .unwrap();
    let other = Mapping::of(Memory::take(&second_memory).unwrap().unwrap());
    let shared_frame = mapping.frame(3);
    assert_ne!(shared_frame, 0, "pagemap shows frames only to root");
    assert_eq!(shared_frame, other.frame(3));
    println!(
        "virtax-try: before writing, page 3 of both regions is the one frame {shared_frame:#x}"
    );

    for index in [3, 4, 10] {
        mapping.write(index, 0xee);
    }
    for index in 0..PAGES {
        let mut wanted = base_page(index);
        if [3, 4, 10].contains(&index) {
            wanted[100] = 0xee;
        }
        assert_eq!(mapping.page(index), wanted, "page {index}");
        assert_eq!(
            other.page(index),
            base_page(index),
            "the other region's page {index}"
        );
    }
    assert_ne!(mapping.frame(3), other.frame(3));
    assert_eq!(other.frame(3), shared_frame);
    assert_eq!(mapping.frame(5), other.frame(5));
    println!(
        "virtax-try: after writing, page 3 is frame {:#x} here and still {:#x} in the other region; page 5 is shared as {:#x}",
        mapping.frame(3),
        other.frame(3),
        mapping.frame(5)
    );
    assert_eq!(
        std::fs::read(&base_path).unwrap(),
        base,
        "the base file never changes"
    );
    println!("virtax-try: the base file is unchanged");

    let written = pages(&control.written(&first.name, first.size).unwrap().unwrap());
    assert_eq!(written, vec![(3, 2), (10, 1)]);
    println!("virtax-try: written says pages (first, count) {written:?}");
    assert_eq!(
        control.written(&first.name, first.size).unwrap().unwrap(),
        vec![]
    );
    mapping.write(10, 0xdd);
    mapping.write(11, 0xdd);
    let written = pages(&control.written(&first.name, first.size).unwrap().unwrap());
    assert_eq!(written, vec![(10, 2)]);
    println!("virtax-try: asked again it says nothing, and after two more writes {written:?}");

    let frozen = control.freeze(&first.name).unwrap().unwrap();
    let shared = own(&first);
    assert_eq!(
        frozen.chain.under,
        vec![
            Under::Provided(base_layer.clone()),
            Under::Shared(shared.clone())
        ]
    );
    mapping.write(20, 0xcc);
    mapping.write(3, 0xcc);
    assert_eq!(mapping.page(20)[100], 0xcc);
    assert_eq!(mapping.page(4)[100], 0xee);
    assert_eq!(
        pages(&control.written(&first.name, first.size).unwrap().unwrap()),
        vec![(3, 1), (20, 1)]
    );
    println!(
        "virtax-try: frozen: {} is shared now, writes go to {}",
        shared,
        own(&frozen)
    );

    let exported_path = directory.join(format!("virtax-snapshot-{run}"));
    let exported = HostFile::from(exported_path.clone());
    assert_eq!(
        control.export(&shared, &exported).unwrap(),
        Ok(shared.clone())
    );
    assert!(matches!(
        control.export(&own(&frozen), &exported).unwrap(),
        Err(ExportFailure::NotShared(_))
    ));
    assert!(matches!(
        control.export(&missing, &exported).unwrap(),
        Err(ExportFailure::NoSuchLayer(_))
    ));
    let snapshot = layer(&format!("snapshot-{run}"));
    control.import(&snapshot, &exported).unwrap().unwrap();
    let third = control
        .create(Bytes(PAGES * PAGE), &[base_layer.clone(), snapshot.clone()])
        .unwrap()
        .unwrap();
    let third_memory = memory(&format!("third-{run}"));
    control
        .map(&third.name, &third_memory, Bytes(0))
        .unwrap()
        .unwrap();
    let restored = Mapping::of(Memory::take(&third_memory).unwrap().unwrap());
    for index in 0..PAGES {
        let mut wanted = base_page(index);
        match index {
            3 | 4 => wanted[100] = 0xee,
            10 | 11 => wanted[100] = 0xdd,
            _ => {}
        }
        assert_eq!(restored.page(index), wanted, "restored page {index}");
    }
    println!(
        "virtax-try: exported {} to a file of {} bytes, imported it as {} over the base: it reads what was written before the freeze",
        shared,
        std::fs::metadata(&exported_path).unwrap().len(),
        snapshot
    );

    let empty = control.create(Bytes(4 * PAGE), &[]).unwrap().unwrap();
    let empty_memory = memory(&format!("empty-{run}"));
    control
        .map(&empty.name, &empty_memory, Bytes(0))
        .unwrap()
        .unwrap();
    let blank = Mapping::of(Memory::take(&empty_memory).unwrap().unwrap());
    assert!(blank.page(1).iter().all(|byte| *byte == 0));
    blank.write(1, 7);
    assert_eq!(blank.page(1)[100], 7);
    println!("virtax-try: a region over nothing starts empty");

    std::fs::remove_file(&base_path).unwrap();
    std::fs::remove_file(&exported_path).unwrap();
}
