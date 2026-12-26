use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use virtax_host_module::{PAGE, Storage};

use crate::common::{
    forgotten, freeze, frozen_layer, mapped, pages, read_out, removed, striped, threads,
    try_directory,
};
use crate::mapping::Address;

const LOOP_SET_FD: libc::c_ulong = 0x4c00;
const LOOP_CLR_FD: libc::c_ulong = 0x4c01;
const LOOP_CTL_GET_FREE: libc::c_ulong = 0x4c82;
const CGROUP: &str = "/sys/fs/cgroup";

/// A loop device over a file of one byte, its reads or writes held back by cgroup v2's io.max as `throttle` says
/// (`rbps=…` or `wbps=…`): the kernel pins the pages a direct read goes into, or a direct write comes from, before it
/// submits the I/O, so I/O held back keeps its page pinned that long. Loop devices and throttling are built into the kernels a host runs, so the test
/// needs no tool and no module.
struct Slow {
    device: std::fs::File,
    path: String,
    file: PathBuf,
    group: Option<PathBuf>,
}

fn written_to(path: &std::path::Path, what: &str) {
    std::fs::write(path, what)
        .unwrap_or_else(|error| panic!("{}: {what}: {error}", path.display()));
}

impl Slow {
    fn made(name: &str, byte: u8, throttle: Option<&str>) -> Self {
        let file = try_directory().join(format!("{name}.img"));
        std::fs::write(&file, vec![byte; 1 << 20]).expect("the test machine can do this");
        let backing = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&file)
            .expect("the test machine can do this");
        let control =
            std::fs::File::open("/dev/loop-control").expect("the test machine has loop devices");
        // SAFETY: LOOP_CTL_GET_FREE takes no argument and answers a device number.
        let number = unsafe { libc::ioctl(control.as_raw_fd(), LOOP_CTL_GET_FREE) };
        assert!(number >= 0, "{}", std::io::Error::last_os_error());
        let path = format!("/dev/loop{number}");
        let device = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .expect("the test machine can do this");
        // SAFETY: LOOP_SET_FD takes the backing file's descriptor, open for this call.
        let set = unsafe { libc::ioctl(device.as_raw_fd(), LOOP_SET_FD, backing.as_raw_fd()) };
        assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
        let group = throttle.map(|throttle| {
            let root = std::path::Path::new(CGROUP);
            if !root.join("cgroup.controllers").exists() {
                let (source, target, kind) = (c"none", c"/sys/fs/cgroup", c"cgroup2");
                // SAFETY: the strings are NUL-terminated and live through the call.
                let mounted = unsafe {
                    libc::mount(
                        source.as_ptr(),
                        target.as_ptr(),
                        kind.as_ptr(),
                        0,
                        std::ptr::null(),
                    )
                };
                assert_eq!(
                    mounted,
                    0,
                    "cgroup2 mounts: {}",
                    std::io::Error::last_os_error()
                );
            }
            let group = root.join(format!("virtax-try-{name}"));
            std::fs::create_dir(&group).expect("the test machine can do this");
            written_to(&root.join("cgroup.subtree_control"), "+io");
            let metadata = std::fs::metadata(&path).expect("the test machine can do this");
            let device = std::os::unix::fs::MetadataExt::rdev(&metadata);
            written_to(
                &group.join("io.max"),
                &format!("{}:{} {throttle}", libc::major(device), libc::minor(device)),
            );
            written_to(&group.join("cgroup.procs"), &std::process::id().to_string());
            group
        });
        Self {
            device,
            path,
            file,
            group,
        }
    }
}

impl Drop for Slow {
    fn drop(&mut self) {
        if let Some(group) = &self.group {
            let _ = std::fs::write(
                std::path::Path::new(CGROUP).join("cgroup.procs"),
                std::process::id().to_string(),
            );
            let _ = std::fs::remove_dir(group);
        }
        // SAFETY: LOOP_CLR_FD takes no argument.
        let _ = unsafe { libc::ioctl(self.device.as_raw_fd(), LOOP_CLR_FD, 0) };
        let _ = std::fs::remove_file(&self.file);
    }
}

/// Reads the device's first page straight into `into` (O_DIRECT): the kernel holds the page pinned to be written
/// from the read's start until it has ended.
fn read_direct(path: &str, into: &Address) -> std::io::Result<()> {
    let device = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECT)
        .open(path)?;
    // SAFETY: `into` is a page of a live, writable mapping, aligned as O_DIRECT asks.
    let read = unsafe { libc::pread(device.as_raw_fd(), into.0.cast(), PAGE as usize, 0) };
    if read == PAGE as isize {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// A page the kernel holds pinned to be written while its region is frozen (an O_DIRECT read held on its way by a
/// slow device): what the read puts in it after the freeze is the machine's, in its new own layer, and the layer
/// frozen keeps the page as it was at the freeze.
#[test]
#[ignore = "needs root and the host module loaded"]
fn a_page_pinned_to_be_written_across_a_freeze_is_copied_down_and_the_layer_frozen_keeps_it_as_it_was()
 {
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let storage = Storage::open().unwrap();
    let slow = Slow::made(&format!("pinned-{run}"), 0xab, Some("rbps=2048"));
    let (region, mapping) = mapped(&control, 16, &[], &format!("pinned-{run}"));
    for index in 0..16 {
        mapping.write(index, 0x11);
    }
    let into = Address(mapping.address().0.wrapping_add(5 * PAGE as usize));
    let path = slow.path.clone();
    let reading = std::thread::spawn(move || read_direct(&path, &into));
    std::thread::sleep(Duration::from_millis(300));
    let started = Instant::now();
    let frozen = freeze(&control, &region);
    let took = started.elapsed();
    assert!(
        !reading.is_finished(),
        "the read is still on its way when the freeze is made"
    );
    reading
        .join()
        .expect("the read's thread ends")
        .expect("the read is done");
    assert!(
        took < Duration::from_millis(500),
        "the freeze does not wait for the read: {took:?}"
    );
    assert!(
        mapping.page(5).iter().all(|&byte| byte == 0xab),
        "the machine sees what the read put in its page"
    );
    let shared = frozen_layer(&frozen);
    let kept = read_out(&storage, &shared);
    assert_eq!(kept.len(), 16, "the layer frozen has every page written");
    for (index, page) in &kept {
        assert!(
            page[100] == 0x11
                && page
                    .iter()
                    .enumerate()
                    .all(|(at, &byte)| at == 100 || byte == 0),
            "the layer frozen keeps page {index} as it was at the freeze"
        );
    }
    assert_eq!(
        pages(&control.holds(&frozen.chain.own).unwrap().unwrap()),
        vec![(5, 1)],
        "the pinned page is the new own layer's, and no other page is"
    );
    mapping.write(5, 0x22);
    mapping.write(6, 0x22);
    assert_eq!(
        pages(&control.holds(&frozen.chain.own).unwrap().unwrap()),
        vec![(5, 2)],
        "a write to the page pinned goes to the own layer's page it has, a write to another copies up"
    );
    assert_eq!(read_out(&storage, &shared), kept);
    println!(
        "virtax-try: a page pinned to be written across a freeze was copied down; the layer frozen kept it as it was"
    );
    removed(&control, vec![(frozen, mapping)]);
    forgotten(&control, [&shared]);
}

/// Writes `from` straight to the device's first page (O_DIRECT): the kernel holds the page pinned to be read from
/// the write's start until it has ended.
fn write_direct(path: &str, from: &Address) -> std::io::Result<()> {
    let device = OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_DIRECT)
        .open(path)?;
    // SAFETY: `from` is a page of a live mapping, aligned as O_DIRECT asks.
    let written = unsafe { libc::pwrite(device.as_raw_fd(), from.0.cast(), PAGE as usize, 0) };
    if written == PAGE as isize {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn page_address(mapping: &crate::mapping::Mapping, index: u64) -> Address {
    Address(mapping.address().0.wrapping_add((index * PAGE) as usize))
}

/// A page the kernel holds pinned to be written is told written by every written() call while it stays pinned, and
/// by the one that finds it let go: what the pin writes no mapping sees, and a move that trusted the mappings alone
/// would carry the page as it was before the pin wrote it.
#[test]
#[ignore = "needs root and the host module loaded"]
fn a_page_pinned_to_be_written_is_told_written_in_every_round_while_it_stays_pinned() {
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let slow = Slow::made(&format!("told-{run}"), 0xab, Some("rbps=1024"));
    let (region, mapping) = mapped(&control, 16, &[], &format!("told-{run}"));
    for index in 0..16 {
        mapping.write(index, 0x11);
    }
    let into = page_address(&mapping, 5);
    let path = slow.path.clone();
    let reading = std::thread::spawn(move || read_direct(&path, &into));
    std::thread::sleep(Duration::from_millis(300));
    let told = || pages(&control.written(&region.name, region.size).unwrap().unwrap());
    assert_eq!(
        told(),
        vec![(0, 16)],
        "the first round tells every page written"
    );
    assert_eq!(
        told(),
        vec![(5, 1)],
        "a round while the read is on its way tells the page it is pinned into"
    );
    assert!(!reading.is_finished(), "the read is still on its way");
    reading
        .join()
        .expect("the read's thread ends")
        .expect("the read is done");
    assert_eq!(
        told(),
        vec![(5, 1)],
        "the round after the read has ended tells the page once more, for what the read put in it"
    );
    assert_eq!(told(), vec![], "and then no longer");
    assert!(mapping.page(5).iter().all(|&byte| byte == 0xab));
    println!(
        "virtax-try: a page pinned to be written was told written in every round while it stayed pinned"
    );
    removed(&control, vec![(region, mapping)]);
}

/// A page the kernel holds pinned that a write would copy up from the layer just frozen, which only this region is
/// over (here pinned to be read, by an O_DIRECT write held on its way, so that the freeze had no reason to look at
/// it): the page itself moves up, the same frame, and the layer frozen gets a copy of it as it was.
#[test]
#[ignore = "needs root and the host module loaded"]
fn a_page_pinned_that_a_write_would_copy_up_from_the_layer_just_frozen_moves_up_instead() {
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let storage = Storage::open().unwrap();
    let slow = Slow::made(&format!("moves-{run}"), 0xab, Some("wbps=1024"));
    let (region, mapping) = mapped(&control, 16, &[], &format!("moves-{run}"));
    for index in 0..16 {
        mapping.write(index, 0x11);
    }
    assert_eq!(
        pages(&control.written(&region.name, region.size).unwrap().unwrap()),
        vec![(0, 16)]
    );
    let from = page_address(&mapping, 5);
    let path = slow.path.clone();
    let writing = std::thread::spawn(move || write_direct(&path, &from));
    std::thread::sleep(Duration::from_millis(300));
    let frame = mapping.frame(5);
    let frozen = freeze(&control, &region);
    mapping.write(5, 0x22);
    assert!(!writing.is_finished(), "the write is still on its way");
    assert_eq!(
        mapping.frame(5),
        frame,
        "the page written is the very page pinned, moved up"
    );
    assert_eq!(
        pages(&control.holds(&frozen.chain.own).unwrap().unwrap()),
        vec![(5, 1)]
    );
    writing
        .join()
        .expect("the write's thread ends")
        .expect("the write is done");
    let shared = frozen_layer(&frozen);
    let kept = read_out(&storage, &shared);
    let page = &kept
        .iter()
        .find(|(index, _)| *index == 5)
        .expect("the layer frozen has page 5")
        .1;
    assert!(page[100] == 0x11, "the layer frozen keeps page 5 as it was");
    assert_eq!(mapping.page(5)[100], 0x22);
    println!("virtax-try: a page pinned was moved up, not copied, from the layer just frozen");
    removed(&control, vec![(frozen, mapping)]);
    forgotten(&control, [&shared]);
}

/// A page the kernel holds pinned to be written is never put away: put away, it would be a page no layer has that
/// the pin goes on writing, and the machine would read it back from the file as it was before.
#[test]
#[ignore = "needs root and the host module loaded"]
fn a_page_pinned_to_be_written_is_never_put_away() {
    const PAGES: u64 = 8192;
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let file = crate::away::File::made("pinned", 128 << 20);
    let slow = Slow::made(&format!("kept-{run}"), 0xab, Some("rbps=1024"));
    let (region, mapping) = mapped(&control, PAGES, &[], &format!("kept-{run}"));
    for index in 0..PAGES {
        mapping.write(index, 0x11);
    }
    let into = page_address(&mapping, 5);
    let path = slow.path.clone();
    let reading = std::thread::spawn(move || read_direct(&path, &into));
    std::thread::sleep(Duration::from_millis(300));
    let away = crate::away::put_away(&control, &file, 4 << 20);
    let now = crate::away::settled(&control, crate::away::Asked::InMemoryAtMost(4 << 20));
    assert!(
        now.put_away.0 >= 16 << 20,
        "the pages past keep are put away: {now:?}"
    );
    assert!(!reading.is_finished(), "the read is still on its way");
    reading
        .join()
        .expect("the read's thread ends")
        .expect("the read is done");
    assert!(
        mapping.page(5).iter().all(|&byte| byte == 0xab),
        "the machine reads what the read put in the page pinned, which was never put away"
    );
    assert!(mapping.page(6)[100] == 0x11);
    println!("virtax-try: a page pinned to be written was never put away");
    removed(&control, vec![(region, mapping)]);
    drop(away);
}

/// What a freeze costs a region mapped by a process that has pinned pages (as a vmm whose guest runs a hypervisor
/// of its own is, from the first pin KVM takes): the pages it has are each looked at for a pin, twice. Sized as
/// freeze's `freeze_holds_a_running_machine_briefly`, which a process that has never pinned measures.
#[test]
#[ignore = "needs root and the host module loaded"]
fn a_freeze_of_a_region_whose_process_has_pinned_pages_is_brief() {
    let run = std::process::id();
    let control = crate::common::open().unwrap();
    let slow = Slow::made(&format!("pins-{run}"), 0xab, None);
    let threads = threads();
    let sizes: Vec<u64> = std::env::var("VIRTAX_TRY_FREEZE_MIB")
        .ok()
        .filter(|sizes| !sizes.is_empty())
        .unwrap_or_else(|| "512".into())
        .split(',')
        .map(|mib| mib.parse().unwrap())
        .collect();
    for mib in sizes {
        let total = mib << 8;
        let (region, mapping) = mapped(&control, total, &[], &format!("pins-{mib}-{run}"));
        read_direct(&slow.path, &mapping.address()).expect("the read is done");
        let written = |index: u64| index % 512 < 128 || index.is_multiple_of(97);
        striped(threads, &[&mapping], total, |memory, index| {
            if written(index) {
                memory.write(index, 0x5e);
            } else {
                let _ = memory.read(index);
            }
        });
        let started = Instant::now();
        let frozen = freeze(&control, &region);
        let first = started.elapsed();
        striped(threads, &[&mapping], total, |memory, index| {
            if index.is_multiple_of(4096) {
                memory.write(index, 0x6f);
            }
        });
        let started = Instant::now();
        let again = freeze(&control, &region);
        let second = started.elapsed();
        println!(
            "virtax-try: freeze of {mib} MiB with every page mapped, by a process that has pinned pages, took {:.2} ms; frozen again after {} more pages were written, {:.2} ms",
            first.as_secs_f64() * 1000.0,
            total / 4096,
            second.as_secs_f64() * 1000.0
        );
        let shared = [frozen_layer(&frozen), frozen_layer(&again)];
        removed(&control, vec![(again, mapping)]);
        forgotten(&control, shared.iter().rev());
    }
}
