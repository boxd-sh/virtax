use std::fs::File;
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use vhost::vhost_user::message::{VhostUserConfigFlags, VhostUserProtocolFeatures};
use vhost::vhost_user::{Frontend, VhostUserFrontend};
use vhost::{VhostBackend, VhostUserMemoryRegionInfo, VringConfigData};
use virtax_host_module::{Control, MemoryLayerName, MemoryName};
use virtax_machine::Bytes as Size;
use vm_memory::mmap::MmapRegion;
use vm_memory::{Bytes, FileOffset, GuestAddress, GuestMemoryMmap, GuestRegionMmap};
use vmm_sys_util::eventfd::EventFd;

use super::{Block, VERSION_1, id, serve};

const MEMORY: usize = 1 << 20;
const SIZE: u16 = 16;
const TABLE: u64 = 0x0;
const AVAILABLE: u64 = 0x1000;
const USED: u64 = 0x2000;
const BUFFERS: u64 = 0x10000;
const WRITE: u16 = 2;
const NEXT: u16 = 1;

#[derive(Default)]
struct Gated {
    open: Mutex<bool>,
    opened: Condvar,
    started: AtomicUsize,
}

impl Gated {
    fn wait(&self) {
        self.started.fetch_add(1, Ordering::SeqCst);
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.opened.wait(open).unwrap();
        }
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }
}

impl Block for Gated {
    type Error = std::io::Error;

    fn size(&self) -> u64 {
        1 << 30
    }

    fn read(&self, _: u64, into: &mut [u8]) -> std::io::Result<()> {
        self.wait();
        into.fill(0x5a);
        Ok(())
    }

    fn write(&self, _: u64, _: &[u8]) -> std::io::Result<()> {
        self.wait();
        Ok(())
    }

    fn write_zeroes(&self, _: u64, _: u64) -> std::io::Result<()> {
        Ok(())
    }

    fn discard(&self, _: u64, _: u64) -> std::io::Result<()> {
        Ok(())
    }

    fn flush(&self) -> std::io::Result<()> {
        Ok(())
    }
}

fn memfd() -> File {
    // SAFETY: memfd_create takes a nul-terminated name and flags and returns a new descriptor.
    let fd = unsafe { libc::memfd_create(c"virtax-test".as_ptr(), 0) };
    assert!(fd >= 0);
    // SAFETY: the descriptor was just created and nothing else owns it.
    let file = unsafe { File::from_raw_fd(fd) };
    file.set_len(MEMORY as u64).unwrap();
    file
}

fn descriptor(memory: &GuestMemoryMmap, index: u16, at: u64, len: u32, flags: u16, next: u16) {
    let base = GuestAddress(TABLE + u64::from(index) * 16);
    memory.write_obj(at, base).unwrap();
    memory.write_obj(len, GuestAddress(base.0 + 8)).unwrap();
    memory.write_obj(flags, GuestAddress(base.0 + 12)).unwrap();
    memory.write_obj(next, GuestAddress(base.0 + 14)).unwrap();
}

fn read_request(memory: &GuestMemoryMmap, request: u16, sector: u64) {
    let first = request * 3;
    let header = BUFFERS + u64::from(request) * 0x2000;
    memory.write_obj(0u32, GuestAddress(header)).unwrap();
    memory.write_obj(sector, GuestAddress(header + 8)).unwrap();
    memory
        .write_obj(0xffu8, GuestAddress(header + 0x1fff))
        .unwrap();
    descriptor(memory, first, header, 16, NEXT, first + 1);
    descriptor(
        memory,
        first + 1,
        header + 0x1000,
        4096,
        NEXT | WRITE,
        first + 2,
    );
    descriptor(memory, first + 2, header + 0x1fff, 1, WRITE, 0);
    memory
        .write_obj(first, GuestAddress(AVAILABLE + 4 + u64::from(request) * 2))
        .unwrap();
}

#[test]
fn the_ring_base_is_given_only_once_every_request_taken_is_answered() {
    check_ring(&memfd(), || {});
}

fn check_ring(file: &File, before_kick: impl FnOnce()) {
    let region =
        MmapRegion::from_file(FileOffset::new(file.try_clone().unwrap(), 0), MEMORY).unwrap();
    let user = region.as_ptr() as u64;
    let memory =
        GuestMemoryMmap::from_regions(vec![GuestRegionMmap::new(region, GuestAddress(0)).unwrap()])
            .unwrap();

    let block = Arc::new(Gated::default());
    let (ours, theirs) = UnixStream::pair().unwrap();
    let serving = std::thread::spawn({
        let block = block.clone();
        move || {
            serve(
                theirs,
                block,
                id("gated"),
                1,
                &super::Channel::default(),
                &watcher(),
                "gated",
            )
        }
    });
    let mut frontend = Frontend::from_stream(ours, 1);
    frontend.set_owner().unwrap();
    let offered = frontend.get_features().unwrap();
    let protocol = vhost::vhost_user::VhostUserVirtioFeatures::PROTOCOL_FEATURES.bits();
    assert_eq!(offered & (VERSION_1 | protocol), VERSION_1 | protocol);
    frontend.set_features(VERSION_1 | protocol).unwrap();
    let features = frontend.get_protocol_features().unwrap();
    assert!(features.contains(VhostUserProtocolFeatures::CONFIG));
    frontend
        .set_protocol_features(VhostUserProtocolFeatures::CONFIG | VhostUserProtocolFeatures::MQ)
        .unwrap();
    let (_, config) = frontend
        .get_config(0, 8, VhostUserConfigFlags::WRITABLE, &[0; 8])
        .unwrap();
    assert_eq!(config.as_slice(), &((1u64 << 30) / 512).to_le_bytes());
    frontend
        .set_mem_table(&[VhostUserMemoryRegionInfo {
            guest_phys_addr: 0,
            memory_size: MEMORY as u64,
            userspace_addr: user,
            mmap_offset: 0,
            mmap_handle: file.as_raw_fd(),
        }])
        .unwrap();
    frontend.set_vring_num(0, SIZE).unwrap();
    frontend
        .set_vring_addr(
            0,
            &VringConfigData {
                queue_max_size: SIZE,
                queue_size: SIZE,
                flags: 0,
                desc_table_addr: user + TABLE,
                used_ring_addr: user + USED,
                avail_ring_addr: user + AVAILABLE,
                log_addr: None,
            },
        )
        .unwrap();
    frontend.set_vring_base(0, 0).unwrap();
    let call = EventFd::new(0).unwrap();
    let kick = EventFd::new(0).unwrap();
    frontend.set_vring_call(0, &call).unwrap();
    frontend.set_vring_kick(0, &kick).unwrap();
    frontend.set_vring_enable(0, true).unwrap();

    read_request(&memory, 0, 8);
    read_request(&memory, 1, 16);
    memory.write_obj(2u16, GuestAddress(AVAILABLE + 2)).unwrap();
    before_kick();
    kick.write(1).unwrap();
    while block.started.load(Ordering::SeqCst) < 2 {
        std::thread::sleep(Duration::from_millis(5));
    }

    let (based, base) = channel();
    let stopping = std::thread::spawn(move || {
        let _ = based.send(frontend.get_vring_base(0));
        frontend
    });
    assert!(
        base.recv_timeout(Duration::from_millis(300)).is_err(),
        "the base is given while requests are in flight"
    );
    assert_eq!(memory.read_obj::<u16>(GuestAddress(USED + 2)).unwrap(), 0);
    block.open();
    assert_eq!(
        base.recv_timeout(Duration::from_secs(5)).unwrap().unwrap(),
        2
    );
    assert_eq!(memory.read_obj::<u16>(GuestAddress(USED + 2)).unwrap(), 2);
    for request in 0..2u64 {
        let header = BUFFERS + request * 0x2000;
        assert_eq!(
            memory
                .read_obj::<u8>(GuestAddress(header + 0x1fff))
                .unwrap(),
            0
        );
        assert_eq!(
            memory
                .read_obj::<u8>(GuestAddress(header + 0x1000))
                .unwrap(),
            0x5a
        );
    }
    drop(stopping.join().unwrap());
    serving.join().unwrap().unwrap();
}

#[test]
#[ignore = "needs root and the host module loaded"]
fn the_host_module_s_memory_is_served_and_what_the_server_writes_is_counted_as_written() {
    let control = Control::open().unwrap();
    let own = MemoryLayerName::try_from(format!("virtax-blk-{}", std::process::id())).unwrap();
    let region = control
        .create(Size(MEMORY as u64), &[], &own)
        .unwrap()
        .unwrap();
    let name = MemoryName::try_from(format!("virtax-blk-{}", std::process::id())).unwrap();
    control.map(&region.name, &name, Size(0)).unwrap().unwrap();
    let memory = virtax_host_module::Memory::take(&name).unwrap().unwrap();
    let size = Size(MEMORY as u64);
    check_ring(memory.file(), || {
        control.written(&region.name, size).unwrap().unwrap();
    });
    let written: Vec<(u64, u64)> = control
        .written(&region.name, size)
        .unwrap()
        .unwrap()
        .iter()
        .map(|run| (run.from.0, run.size.0))
        .collect();
    for page in [USED, BUFFERS + 0x1000, BUFFERS + 0x3000] {
        assert!(
            written
                .iter()
                .any(|(from, size)| *from <= page && page < from + size),
            "page {page:#x} is counted as written: {written:?}"
        );
    }
    drop(memory);
    control.remove(&region.name).unwrap().unwrap();
}

struct Growing(AtomicU64);

impl Block for Growing {
    type Error = std::io::Error;

    fn size(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    fn read(&self, _: u64, into: &mut [u8]) -> std::io::Result<()> {
        into.fill(0);
        Ok(())
    }

    fn write(&self, _: u64, _: &[u8]) -> std::io::Result<()> {
        Ok(())
    }

    fn write_zeroes(&self, _: u64, _: u64) -> std::io::Result<()> {
        Ok(())
    }

    fn discard(&self, _: u64, _: u64) -> std::io::Result<()> {
        Ok(())
    }

    fn flush(&self) -> std::io::Result<()> {
        Ok(())
    }
}

fn capacity(frontend: &mut Frontend) -> u64 {
    let (_, config) = frontend
        .get_config(0, 8, VhostUserConfigFlags::WRITABLE, &[0; 8])
        .unwrap();
    u64::from_le_bytes(config.as_slice().try_into().unwrap())
}

#[test]
fn a_frontend_that_gave_a_channel_is_told_on_it_when_the_disk_grows_and_reads_the_new_size() {
    let block = Arc::new(Growing(AtomicU64::new(1 << 30)));
    let told = Arc::new(super::Channel::default());
    assert!(!told.config_changed().unwrap());
    let (ours, theirs) = UnixStream::pair().unwrap();
    let serving = std::thread::spawn({
        let (block, told) = (block.clone(), told.clone());
        move || {
            serve(
                theirs,
                block,
                id("growing"),
                1,
                &told,
                &watcher(),
                "growing",
            )
        }
    });
    let mut frontend = Frontend::from_stream(ours, 1);
    frontend.set_owner().unwrap();
    frontend.get_features().unwrap();
    let protocol = vhost::vhost_user::VhostUserVirtioFeatures::PROTOCOL_FEATURES.bits();
    frontend.set_features(VERSION_1 | protocol).unwrap();
    let offered = frontend.get_protocol_features().unwrap();
    assert!(offered.contains(VhostUserProtocolFeatures::BACKEND_REQ));
    frontend
        .set_protocol_features(
            VhostUserProtocolFeatures::CONFIG
                | VhostUserProtocolFeatures::BACKEND_REQ
                | VhostUserProtocolFeatures::REPLY_ACK,
        )
        .unwrap();
    let (mut listening, given) = UnixStream::pair().unwrap();
    frontend.set_backend_request_fd(&given).unwrap();
    assert_eq!(capacity(&mut frontend), (1 << 30) / 512);

    block.0.store(3 << 30, Ordering::Release);
    assert!(told.config_changed().unwrap());
    let mut message = [0u8; 12];
    listening.read_exact(&mut message).unwrap();
    assert_eq!(u32::from_le_bytes(message[..4].try_into().unwrap()), 2);
    assert_eq!(u32::from_le_bytes(message[8..].try_into().unwrap()), 0);
    assert_eq!(capacity(&mut frontend), (3 << 30) / 512);

    drop(frontend);
    serving.join().unwrap().unwrap();
}

struct Plenty;

impl super::Room for Plenty {
    fn free(&self) -> std::io::Result<super::Free> {
        Ok(super::Free {
            free: 1 << 40,
            total: 1 << 40,
        })
    }
}

fn watcher() -> Arc<super::Watcher> {
    super::Watcher::start(Arc::new(Plenty), super::BUDGET).unwrap()
}

struct Space(AtomicU64);

impl super::Room for Space {
    fn free(&self) -> std::io::Result<super::Free> {
        Ok(super::Free {
            free: self.0.load(Ordering::SeqCst),
            total: 1 << 40,
        })
    }
}

#[derive(Default)]
struct Recorded {
    done: Mutex<Vec<String>>,
    unpushed: AtomicU64,
}

impl Recorded {
    fn done(&self) -> Vec<String> {
        self.done.lock().unwrap().clone()
    }
}

impl Block for Recorded {
    type Error = std::io::Error;

    fn size(&self) -> u64 {
        1 << 30
    }

    fn read(&self, _: u64, into: &mut [u8]) -> std::io::Result<()> {
        into.fill(0x5a);
        Ok(())
    }

    fn write(&self, at: u64, _: &[u8]) -> std::io::Result<()> {
        self.done.lock().unwrap().push(format!("write {at}"));
        Ok(())
    }

    fn write_zeroes(&self, at: u64, _: u64) -> std::io::Result<()> {
        self.done.lock().unwrap().push(format!("zeroes {at}"));
        Ok(())
    }

    fn discard(&self, at: u64, _: u64) -> std::io::Result<()> {
        self.done.lock().unwrap().push(format!("discard {at}"));
        Ok(())
    }

    fn flush(&self) -> std::io::Result<()> {
        self.done.lock().unwrap().push("flush".into());
        Ok(())
    }

    fn unpushed(&self) -> u64 {
        self.unpushed.load(Ordering::SeqCst)
    }
}

struct Ring {
    frontend: Frontend,
    memory: GuestMemoryMmap,
    kick: EventFd,
    _call: EventFd,
    _file: File,
    serving: std::thread::JoinHandle<std::io::Result<()>>,
}

fn ring<B: Block>(block: Arc<B>, watcher: Arc<super::Watcher>) -> Ring {
    let file = memfd();
    let region =
        MmapRegion::from_file(FileOffset::new(file.try_clone().unwrap(), 0), MEMORY).unwrap();
    let user = region.as_ptr() as u64;
    let memory =
        GuestMemoryMmap::from_regions(vec![GuestRegionMmap::new(region, GuestAddress(0)).unwrap()])
            .unwrap();
    let (ours, theirs) = UnixStream::pair().unwrap();
    let serving = std::thread::spawn(move || {
        serve(
            theirs,
            block,
            id("held"),
            1,
            &super::Channel::default(),
            &watcher,
            "held",
        )
    });
    let mut frontend = Frontend::from_stream(ours, 1);
    frontend.set_owner().unwrap();
    frontend.get_features().unwrap();
    let protocol = vhost::vhost_user::VhostUserVirtioFeatures::PROTOCOL_FEATURES.bits();
    frontend.set_features(VERSION_1 | protocol).unwrap();
    frontend.get_protocol_features().unwrap();
    frontend
        .set_protocol_features(VhostUserProtocolFeatures::CONFIG | VhostUserProtocolFeatures::MQ)
        .unwrap();
    frontend
        .set_mem_table(&[VhostUserMemoryRegionInfo {
            guest_phys_addr: 0,
            memory_size: MEMORY as u64,
            userspace_addr: user,
            mmap_offset: 0,
            mmap_handle: file.as_raw_fd(),
        }])
        .unwrap();
    frontend.set_vring_num(0, SIZE).unwrap();
    frontend
        .set_vring_addr(
            0,
            &VringConfigData {
                queue_max_size: SIZE,
                queue_size: SIZE,
                flags: 0,
                desc_table_addr: user + TABLE,
                used_ring_addr: user + USED,
                avail_ring_addr: user + AVAILABLE,
                log_addr: None,
            },
        )
        .unwrap();
    frontend.set_vring_base(0, 0).unwrap();
    let call = EventFd::new(0).unwrap();
    let kick = EventFd::new(0).unwrap();
    frontend.set_vring_call(0, &call).unwrap();
    frontend.set_vring_kick(0, &kick).unwrap();
    frontend.set_vring_enable(0, true).unwrap();
    Ring {
        frontend,
        memory,
        kick,
        _call: call,
        _file: file,
        serving,
    }
}

const OUT: u32 = 1;
const FLUSH: u32 = 4;

impl Ring {
    fn header(&self, request: u16) -> u64 {
        BUFFERS + u64::from(request) * 0x2000
    }

    fn change(&self, request: u16, kind: u32, sector: u64) {
        let memory = &self.memory;
        let first = request * 3;
        let header = self.header(request);
        memory.write_obj(kind, GuestAddress(header)).unwrap();
        memory.write_obj(sector, GuestAddress(header + 8)).unwrap();
        memory
            .write_obj(0xffu8, GuestAddress(header + 0x1fff))
            .unwrap();
        match kind {
            OUT => {
                descriptor(memory, first, header, 16, NEXT, first + 1);
                descriptor(memory, first + 1, header + 0x1000, 4096, NEXT, first + 2);
                descriptor(memory, first + 2, header + 0x1fff, 1, WRITE, 0);
            }
            _ => {
                descriptor(memory, first, header, 16, NEXT, first + 2);
                descriptor(memory, first + 2, header + 0x1fff, 1, WRITE, 0);
            }
        }
        memory
            .write_obj(first, GuestAddress(AVAILABLE + 4 + u64::from(request) * 2))
            .unwrap();
    }

    fn submit(&self, count: u16) {
        self.memory
            .write_obj(count, GuestAddress(AVAILABLE + 2))
            .unwrap();
        self.kick.write(1).unwrap();
    }

    fn answered(&self) -> u16 {
        self.memory.read_obj::<u16>(GuestAddress(USED + 2)).unwrap()
    }

    fn status(&self, request: u16) -> u8 {
        self.memory
            .read_obj::<u8>(GuestAddress(self.header(request) + 0x1fff))
            .unwrap()
    }

    fn until_answered(&self, count: u16, within: Duration) {
        let started = std::time::Instant::now();
        while self.answered() < count {
            assert!(
                started.elapsed() < within,
                "{} of {count} requests answered",
                self.answered()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

const ROOM: Duration = Duration::from_millis(300);

#[test]
fn writes_wait_unfailed_while_reads_go_on_and_complete_in_order_once_there_is_room() {
    let block = Arc::new(Recorded::default());
    block.unpushed.store(2 << 20, Ordering::SeqCst);
    let ring = ring(
        block.clone(),
        super::Watcher::start(Arc::new(Plenty), 1 << 20).unwrap(),
    );
    std::thread::sleep(ROOM);
    ring.change(0, OUT, 8);
    read_request(&ring.memory, 1, 16);
    ring.change(2, FLUSH, 0);
    ring.change(3, OUT, 24);
    ring.submit(4);
    ring.until_answered(1, Duration::from_secs(2));
    assert_eq!(ring.status(1), 0, "the read is answered");
    std::thread::sleep(ROOM);
    assert_eq!(
        ring.answered(),
        1,
        "only the read is answered while writes wait"
    );
    for request in [0, 2, 3] {
        assert_eq!(
            ring.status(request),
            0xff,
            "request {request} is left as it was"
        );
    }
    assert!(
        block.done().is_empty(),
        "nothing is written: {:?}",
        block.done()
    );

    block.unpushed.store(0, Ordering::SeqCst);
    ring.until_answered(4, Duration::from_secs(3));
    for request in [0, 2, 3] {
        assert_eq!(
            ring.status(request),
            0,
            "request {request} is done, not failed"
        );
    }
    let done = block.done();
    let first = done.iter().position(|seen| seen == "write 4096").unwrap();
    let flush = done.iter().position(|seen| seen == "flush").unwrap();
    assert!(
        first < flush,
        "the flush waits behind the write before it: {done:?}"
    );
    assert!(done.contains(&"write 12288".to_owned()), "{done:?}");
    drop(ring.frontend);
    ring.serving.join().unwrap().unwrap();
}

#[test]
fn writes_wait_while_the_worker_s_disk_is_short_of_room_and_go_on_once_it_is_not() {
    let space = Arc::new(Space(AtomicU64::new(1 << 30)));
    let block = Arc::new(Recorded::default());
    let ring = ring(
        block.clone(),
        super::Watcher::start(space.clone(), super::BUDGET).unwrap(),
    );
    std::thread::sleep(ROOM);
    ring.change(0, OUT, 8);
    ring.submit(1);
    std::thread::sleep(ROOM);
    assert_eq!(ring.answered(), 0);
    space.0.store(100 << 30, Ordering::SeqCst);
    ring.until_answered(1, Duration::from_secs(2));
    assert_eq!(ring.status(0), 0);
    assert_eq!(block.done(), ["write 4096"]);
    drop(ring.frontend);
    ring.serving.join().unwrap().unwrap();
}

#[test]
fn a_disk_whose_writes_wait_holds_up_no_other_disk() {
    let watcher = super::Watcher::start(Arc::new(Plenty), 1 << 20).unwrap();
    let full = Arc::new(Recorded::default());
    full.unpushed.store(2 << 20, Ordering::SeqCst);
    let other = Arc::new(Recorded::default());
    let waiting = ring(full.clone(), watcher.clone());
    let going = ring(other.clone(), watcher);
    std::thread::sleep(ROOM);
    waiting.change(0, OUT, 8);
    waiting.submit(1);
    going.change(0, OUT, 8);
    going.change(1, FLUSH, 0);
    going.submit(2);
    going.until_answered(2, Duration::from_secs(1));
    assert_eq!(going.status(0), 0);
    assert_eq!(going.status(1), 0);
    assert_eq!(waiting.answered(), 0);
    assert!(full.done().is_empty());
    for ring in [waiting, going] {
        drop(ring.frontend);
        ring.serving.join().unwrap().unwrap();
    }
}

#[test]
fn a_disk_whose_vmm_is_gone_with_writes_waiting_ends_without_touching_the_machine_s_memory() {
    let block = Arc::new(Recorded::default());
    block.unpushed.store(2 << 20, Ordering::SeqCst);
    let ring = ring(
        block.clone(),
        super::Watcher::start(Arc::new(Plenty), 1 << 20).unwrap(),
    );
    std::thread::sleep(ROOM);
    ring.change(0, OUT, 8);
    ring.change(1, FLUSH, 0);
    ring.submit(2);
    std::thread::sleep(ROOM);
    let (ended, end) = channel();
    let Ring {
        frontend,
        serving,
        memory,
        ..
    } = ring;
    drop(frontend);
    std::thread::spawn(move || {
        let _ = ended.send(serving.join().unwrap());
    });
    end.recv_timeout(Duration::from_secs(2))
        .expect("serving ends though writes wait")
        .unwrap();
    assert_eq!(memory.read_obj::<u16>(GuestAddress(USED + 2)).unwrap(), 0);
    for request in 0..2u64 {
        assert_eq!(
            memory
                .read_obj::<u8>(GuestAddress(BUFFERS + request * 0x2000 + 0x1fff))
                .unwrap(),
            0xff
        );
    }
    assert!(block.done().is_empty());
}

#[test]
fn a_vmm_that_stops_the_queues_to_save_or_stop_its_machine_gets_every_waiting_write_done() {
    let block = Arc::new(Recorded::default());
    block.unpushed.store(2 << 20, Ordering::SeqCst);
    let ring = ring(
        block.clone(),
        super::Watcher::start(Arc::new(Plenty), 1 << 20).unwrap(),
    );
    std::thread::sleep(ROOM);
    ring.change(0, OUT, 8);
    ring.change(1, FLUSH, 0);
    ring.change(2, OUT, 24);
    ring.submit(3);
    std::thread::sleep(ROOM);
    assert_eq!(ring.answered(), 0);
    let Ring {
        frontend,
        serving,
        memory,
        ..
    } = ring;
    let (based, base) = channel();
    let stopping = std::thread::spawn(move || {
        let _ = based.send(frontend.get_vring_base(0));
        frontend
    });
    assert_eq!(
        base.recv_timeout(Duration::from_secs(5))
            .expect("the base is given though the disk is still short of room")
            .unwrap(),
        3
    );
    assert_eq!(memory.read_obj::<u16>(GuestAddress(USED + 2)).unwrap(), 3);
    for request in 0..3u64 {
        assert_eq!(
            memory
                .read_obj::<u8>(GuestAddress(BUFFERS + request * 0x2000 + 0x1fff))
                .unwrap(),
            0
        );
    }
    let done = block.done();
    let first = done.iter().position(|seen| seen == "write 4096").unwrap();
    let flush = done.iter().position(|seen| seen == "flush").unwrap();
    assert!(
        first < flush,
        "the flush waits behind the write before it: {done:?}"
    );
    assert!(done.contains(&"write 12288".to_owned()), "{done:?}");
    drop(stopping.join().unwrap());
    serving.join().unwrap().unwrap();
}
