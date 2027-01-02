//! The guest of a bench machine, as its vmm and its driver would be: it
//! writes its disk through the vhost-user socket of whichever storage server
//! serves it, keeps what it wrote, and reads it back. Adapted from the
//! storage server's own carry test.

use std::collections::BTreeMap;
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::UnixStream;

use vhost::vhost_user::message::VhostUserProtocolFeatures;
use vhost::vhost_user::{Frontend, VhostUserFrontend};
use vhost::{VhostBackend, VhostUserMemoryRegionInfo, VringConfigData};
use vm_memory::mmap::MmapRegion;
use vm_memory::{Bytes as _, FileOffset, GuestAddress, GuestMemoryMmap, GuestRegionMmap};
use vmm_sys_util::eventfd::EventFd;

use super::super::hibernation::PATIENCE;
use super::*;

const MEMORY: usize = 1 << 20;
/// Room in the ring for every request at once: three descriptors each.
const SIZE: u16 = 64;
/// How many writes the guest keeps in flight.
pub(in crate::work::tests) const DEPTH: u16 = 16;
const TABLE: u64 = 0x0;
const AVAILABLE: u64 = 0x1000;
const USED: u64 = 0x2000;
const BUFFERS: u64 = 0x10000;
const NEXT: u16 = 1;
const WRITE: u16 = 2;
const VERSION_1: u64 = 1 << 32;
const OUT: u32 = 1;
const IN: u32 = 0;
/// The 4 KiB blocks the guest writes over and over: 32 MiB of its disk.
pub(in crate::work::tests) const SLOTS: u64 = 8192;

fn memfd() -> File {
    // SAFETY: memfd_create takes a nul-terminated name and flags and returns a new descriptor.
    let fd = unsafe { libc::memfd_create(c"virtax-bench-guest".as_ptr(), 0) };
    assert!(fd >= 0);
    // SAFETY: the descriptor was just created and nothing else owns it.
    let file = unsafe { File::from_raw_fd(fd) };
    file.set_len(MEMORY as u64).expect("the memory is sized");
    file
}

/// What block `slot` holds after write `write`: the write's number in its
/// first eight bytes, then a pattern of it, so that a block read back wrong
/// says which write it is from.
fn block_of(write: u64) -> [u8; 4096] {
    let mut block = [(write % 251) as u8; 4096];
    block[..8].copy_from_slice(&write.to_le_bytes());
    block
}

/// The guest: its memory, which every session maps, its ring as a driver
/// keeps it, and what it wrote.
pub(in crate::work::tests) struct Guest {
    file: File,
    memory: GuestMemoryMmap,
    user: u64,
    available: u16,
    used: u16,
    /// The requests in flight, by their chain's head: the write, or none for
    /// a read.
    in_flight: BTreeMap<u16, Option<u64>>,
    free: Vec<u16>,
    /// How many writes it handed over, and the last of each slot.
    next_write: u64,
    last: BTreeMap<u64, u64>,
    /// How many writes are answered.
    pub(in crate::work::tests) answered: u64,
    /// The requests answered as failed: the write (none for a read) and the
    /// status.
    pub(in crate::work::tests) failed: Vec<(Option<u64>, u8)>,
}

/// A session of the guest's disk with one storage server.
pub(in crate::work::tests) struct Session {
    frontend: Frontend,
    kick: EventFd,
    _call: EventFd,
}

impl Guest {
    pub(in crate::work::tests) fn new() -> Self {
        let file = memfd();
        let region = MmapRegion::from_file(
            FileOffset::new(file.try_clone().expect("a copy"), 0),
            MEMORY,
        )
        .expect("mapped");
        let user = region.as_ptr() as u64;
        let memory = GuestMemoryMmap::from_regions(vec![
            GuestRegionMmap::new(region, GuestAddress(0)).expect("a region"),
        ])
        .expect("the memory");
        Self {
            file,
            memory,
            user,
            available: 0,
            used: 0,
            in_flight: BTreeMap::new(),
            free: (0..DEPTH).map(|slot| slot * 3).collect(),
            next_write: 0,
            last: BTreeMap::new(),
            answered: 0,
            failed: Vec::new(),
        }
    }

    /// Opens a session with the storage server whose vhost-user socket is
    /// `socket`, nothing in flight: its ring goes on from where the last
    /// session left it.
    pub(in crate::work::tests) fn connect(&mut self, socket: &Path) -> Session {
        assert!(
            self.in_flight.is_empty(),
            "nothing in flight across sessions"
        );
        let mut frontend =
            Frontend::from_stream(UnixStream::connect(socket).expect("connected"), 1);
        frontend.set_owner().expect("owned");
        let protocol = vhost::vhost_user::VhostUserVirtioFeatures::PROTOCOL_FEATURES.bits();
        frontend.get_features().expect("features offered");
        frontend
            .set_features(VERSION_1 | protocol)
            .expect("features");
        frontend.get_protocol_features().expect("protocol features");
        frontend
            .set_protocol_features(
                VhostUserProtocolFeatures::CONFIG
                    | VhostUserProtocolFeatures::MQ
                    | VhostUserProtocolFeatures::INFLIGHT_SHMFD,
            )
            .expect("protocol features set");
        let (given, inflight) = frontend
            .get_inflight_fd(&vhost::vhost_user::message::VhostUserInflight {
                mmap_size: 0,
                mmap_offset: 0,
                num_queues: 1,
                queue_size: SIZE,
            })
            .expect("a region of what is in flight");
        frontend
            .set_inflight_fd(&given, inflight.as_raw_fd())
            .expect("the region is taken");
        frontend
            .set_mem_table(&[VhostUserMemoryRegionInfo {
                guest_phys_addr: 0,
                memory_size: MEMORY as u64,
                userspace_addr: self.user,
                mmap_offset: 0,
                mmap_handle: self.file.as_raw_fd(),
            }])
            .expect("the memory table");
        frontend.set_vring_num(0, SIZE).expect("the ring's size");
        frontend
            .set_vring_addr(
                0,
                &VringConfigData {
                    queue_max_size: SIZE,
                    queue_size: SIZE,
                    flags: 0,
                    desc_table_addr: self.user + TABLE,
                    used_ring_addr: self.user + USED,
                    avail_ring_addr: self.user + AVAILABLE,
                    log_addr: None,
                },
            )
            .expect("the ring");
        frontend
            .set_vring_base(0, self.available)
            .expect("the base");
        let call = EventFd::new(libc::EFD_NONBLOCK).expect("an eventfd");
        let kick = EventFd::new(0).expect("an eventfd");
        frontend.set_vring_call(0, &call).expect("call");
        frontend.set_vring_kick(0, &kick).expect("kick");
        frontend.set_vring_enable(0, true).expect("enabled");
        Session {
            frontend,
            kick,
            _call: call,
        }
    }

    /// Ends `session` as a vmm stops its device for a save: every request in
    /// flight answered first.
    pub(in crate::work::tests) fn disconnect(&mut self, session: Session) {
        self.drain(&session);
        session.frontend.get_vring_base(0).expect("the base");
    }

    /// Ends `session` as a vmm ended by force does, its process gone: nothing
    /// drained and no base asked, since the storage server may have let the
    /// disk go already. What was in flight is lost, its slots free again;
    /// the next session's ring goes on past it. A slot a lost write was
    /// handed for may hold an older write after.
    pub(in crate::work::tests) fn cut(&mut self, session: Session) {
        drop(session);
        let lost = std::mem::take(&mut self.in_flight);
        self.free.extend(lost.into_keys());
        self.used = self.available;
        self.memory
            .write_obj(self.available, GuestAddress(USED + 2))
            .expect("written");
    }

    fn descriptor(&self, index: u16, at: u64, len: u32, flags: u16, next: u16) {
        let base = TABLE + u64::from(index) * 16;
        let memory = &self.memory;
        memory.write_obj(at, GuestAddress(base)).expect("written");
        memory
            .write_obj(len, GuestAddress(base + 8))
            .expect("written");
        memory
            .write_obj(flags, GuestAddress(base + 12))
            .expect("written");
        memory
            .write_obj(next, GuestAddress(base + 14))
            .expect("written");
    }

    fn offer(&mut self, head: u16, what: Option<u64>) {
        self.memory
            .write_obj(
                head,
                GuestAddress(AVAILABLE + 4 + u64::from(self.available % SIZE) * 2),
            )
            .expect("written");
        self.available = self.available.wrapping_add(1);
        self.memory
            .write_obj(self.available, GuestAddress(AVAILABLE + 2))
            .expect("written");
        self.in_flight.insert(head, what);
    }

    /// How many writes were handed over in all.
    pub(in crate::work::tests) fn handed(&self) -> u64 {
        self.next_write
    }

    /// Hands writes over until `DEPTH` are in flight or `until` writes in
    /// all are handed over, and kicks.
    pub(in crate::work::tests) fn write_on(&mut self, session: &Session, until: u64) {
        self.reap();
        let mut any = false;
        while self.next_write < until
            && let Some(head) = self.free.pop()
        {
            let write = self.next_write;
            self.next_write += 1;
            let slot = write % SLOTS;
            self.last.insert(slot, write);
            let header = BUFFERS + u64::from(head / 3) * 0x2000;
            let memory = &self.memory;
            memory
                .write_obj(OUT, GuestAddress(header))
                .expect("written");
            memory
                .write_obj(0u32, GuestAddress(header + 4))
                .expect("written");
            memory
                .write_obj(slot * 8, GuestAddress(header + 8))
                .expect("written");
            memory
                .write_slice(&block_of(write), GuestAddress(header + 0x1000))
                .expect("written");
            memory
                .write_obj(0xffu8, GuestAddress(header + 16))
                .expect("written");
            self.descriptor(head, header, 16, NEXT, head + 1);
            self.descriptor(head + 1, header + 0x1000, 4096, NEXT, head + 2);
            self.descriptor(head + 2, header + 16, 1, WRITE, 0);
            self.offer(head, Some(write));
            any = true;
        }
        if any {
            session.kick.write(1).expect("kicked");
        }
    }

    /// Waits until every request in flight is answered.
    pub(in crate::work::tests) fn drain(&mut self, session: &Session) {
        let asked = std::time::Instant::now();
        session.kick.write(1).expect("kicked");
        while !self.in_flight.is_empty() {
            assert!(
                asked.elapsed() < PATIENCE,
                "the guest's requests are answered: {} in flight",
                self.in_flight.len()
            );
            std::thread::sleep(Duration::from_micros(200));
            self.reap();
        }
    }

    fn read(&mut self, session: &Session, slot: u64) -> [u8; 4096] {
        let head = self.free.pop().expect("a free slot");
        let header = BUFFERS + u64::from(head / 3) * 0x2000;
        let memory = &self.memory;
        memory.write_obj(IN, GuestAddress(header)).expect("written");
        memory
            .write_obj(0u32, GuestAddress(header + 4))
            .expect("written");
        memory
            .write_obj(slot * 8, GuestAddress(header + 8))
            .expect("written");
        memory
            .write_obj(0xffu8, GuestAddress(header + 16))
            .expect("written");
        self.descriptor(head, header, 16, NEXT, head + 1);
        self.descriptor(head + 1, header + 0x1000, 4096, NEXT | WRITE, head + 2);
        self.descriptor(head + 2, header + 16, 1, WRITE, 0);
        self.offer(head, None);
        self.drain(session);
        let mut block = [0u8; 4096];
        self.memory
            .read_slice(&mut block, GuestAddress(header + 0x1000))
            .expect("read");
        block
    }

    /// Reads back every slot written, nothing else in flight: the slots
    /// that do not hold their last write, each with the write it holds.
    pub(in crate::work::tests) fn read_back(&mut self, session: &Session) -> Vec<(u64, u64, u64)> {
        self.drain(session);
        let mut wrong = Vec::new();
        let last: Vec<(u64, u64)> = self
            .last
            .iter()
            .map(|(slot, write)| (*slot, *write))
            .collect();
        for (slot, write) in last {
            let block = self.read(session, slot);
            if block != block_of(write) {
                let holds = u64::from_le_bytes(block[..8].try_into().expect("eight bytes"));
                wrong.push((slot, write, holds));
            }
        }
        wrong
    }

    /// The write each slot holds, by its first eight bytes, nothing else in
    /// flight: 0 for a slot never written, as for write 0.
    pub(in crate::work::tests) fn holds(&mut self, session: &Session) -> Vec<u64> {
        self.drain(session);
        (0..SLOTS)
            .map(|slot| {
                let block = self.read(session, slot);
                u64::from_le_bytes(block[..8].try_into().expect("eight bytes"))
            })
            .collect()
    }

    /// Reads what the used ring has answered since it last looked.
    fn reap(&mut self) {
        let used: u16 = self.memory.read_obj(GuestAddress(USED + 2)).expect("read");
        while self.used != used {
            let entry = USED + 4 + u64::from(self.used % SIZE) * 8;
            let head: u32 = self.memory.read_obj(GuestAddress(entry)).expect("read");
            let head = u16::try_from(head).expect("a head");
            let what = self
                .in_flight
                .remove(&head)
                .unwrap_or_else(|| panic!("an answer for head {head}, which is not in flight"));
            let header = BUFFERS + u64::from(head / 3) * 0x2000;
            let status: u8 = self
                .memory
                .read_obj(GuestAddress(header + 16))
                .expect("read");
            if status != 0 {
                self.failed.push((what, status));
            } else if what.is_some() {
                self.answered += 1;
            }
            self.free.push(head);
            self.used = self.used.wrapping_add(1);
        }
    }
}
