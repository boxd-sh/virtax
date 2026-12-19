//! A machine saved while many of its writes are in flight and carried on by
//! another vmm over the same memory, again and again: every write the
//! machine handed over is answered once, done, in the session that took it,
//! and the ring's base each save is answered says so.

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

use super::*;

const MEMORY: usize = 1 << 20;
/// Room in the ring for every request at once: three descriptors each.
const SIZE: u16 = 64;
/// How many writes the machine keeps in flight.
const DEPTH: u16 = 16;
const TABLE: u64 = 0x0;
const AVAILABLE: u64 = 0x1000;
const USED: u64 = 0x2000;
const BUFFERS: u64 = 0x10000;
const NEXT: u16 = 1;
const WRITE: u16 = 2;
const VERSION_1: u64 = 1 << 32;
const OUT: u32 = 1;

fn memfd() -> File {
    // SAFETY: memfd_create takes a nul-terminated name and flags and returns a new descriptor.
    let fd = unsafe { libc::memfd_create(c"virtax-carry".as_ptr(), 0) };
    assert!(fd >= 0);
    // SAFETY: the descriptor was just created and nothing else owns it.
    let file = unsafe { File::from_raw_fd(fd) };
    file.set_len(MEMORY as u64).expect("the memory is sized");
    file
}

/// The machine: its memory, which every vmm of it maps, and what it keeps
/// of its own ring, as a driver does.
struct Machine {
    file: File,
    memory: GuestMemoryMmap,
    user: u64,
    /// The next available index it gives, and the used index it has read to.
    available: u16,
    used: u16,
    /// The requests in flight, by their chain's head: which write it is, or
    /// none for a read.
    in_flight: BTreeMap<u16, Option<u64>>,
    free: Vec<u16>,
    /// Every write answered, counted by which it is.
    answered: BTreeMap<u64, u32>,
    next_write: u64,
}

impl Machine {
    fn new() -> Self {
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
            answered: BTreeMap::new(),
            next_write: 0,
        }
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

    /// Hands over writes until `DEPTH` are in flight; whether any was.
    fn hand_over(&mut self) -> bool {
        let mut any = false;
        while let Some(head) = self.free.pop() {
            let write = self.next_write;
            self.next_write += 1;
            let header = BUFFERS + u64::from(head / 3) * 0x2000;
            let memory = &self.memory;
            memory
                .write_obj(OUT, GuestAddress(header))
                .expect("written");
            memory
                .write_obj(0u32, GuestAddress(header + 4))
                .expect("written");
            memory
                .write_obj((write % 512) * 8, GuestAddress(header + 8))
                .expect("written");
            memory
                .write_slice(&[(write % 251) as u8; 4096], GuestAddress(header + 0x1000))
                .expect("written");
            memory
                .write_obj(0xffu8, GuestAddress(header + 16))
                .expect("written");
            self.descriptor(head, header, 16, NEXT, head + 1);
            self.descriptor(head + 1, header + 0x1000, 4096, NEXT, head + 2);
            self.descriptor(head + 2, header + 16, 1, WRITE, 0);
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
            self.in_flight.insert(head, Some(write));
            any = true;
        }
        any
    }

    /// Reads what the used ring has answered since it last looked.
    fn reap(&mut self) {
        let used: u16 = self.memory.read_obj(GuestAddress(USED + 2)).expect("read");
        while self.used != used {
            let entry = USED + 4 + u64::from(self.used % SIZE) * 8;
            let head: u32 = self.memory.read_obj(GuestAddress(entry)).expect("read");
            let head = u16::try_from(head).expect("a head");
            let write = self
                .in_flight
                .remove(&head)
                .unwrap_or_else(|| panic!("an answer for head {head}, which is not in flight"));
            let header = BUFFERS + u64::from(head / 3) * 0x2000;
            let status: u8 = self
                .memory
                .read_obj(GuestAddress(header + 16))
                .expect("read");
            assert_eq!(status, 0, "request {write:?} is answered done");
            if let Some(write) = write {
                *self.answered.entry(write).or_default() += 1;
            }
            self.free.push(head);
            self.used = self.used.wrapping_add(1);
        }
    }
}

/// A vmm of the machine: a vhost-user session of its disk, its ring set up
/// from `base`.
struct Vmm {
    frontend: Frontend,
    kick: EventFd,
    _call: EventFd,
}

impl Vmm {
    fn connect(socket: &Path, machine: &Machine, base: u16) -> Self {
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
                VhostUserProtocolFeatures::CONFIG | VhostUserProtocolFeatures::MQ,
            )
            .expect("protocol features set");
        frontend
            .set_mem_table(&[VhostUserMemoryRegionInfo {
                guest_phys_addr: 0,
                memory_size: MEMORY as u64,
                userspace_addr: machine.user,
                mmap_offset: 0,
                mmap_handle: machine.file.as_raw_fd(),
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
                    desc_table_addr: machine.user + TABLE,
                    used_ring_addr: machine.user + USED,
                    avail_ring_addr: machine.user + AVAILABLE,
                    log_addr: None,
                },
            )
            .expect("the ring");
        frontend.set_vring_base(0, base).expect("the base");
        let call = EventFd::new(libc::EFD_NONBLOCK).expect("an eventfd");
        let kick = EventFd::new(0).expect("an eventfd");
        frontend.set_vring_call(0, &call).expect("call");
        frontend.set_vring_kick(0, &kick).expect("kick");
        frontend.set_vring_enable(0, true).expect("enabled");
        Self {
            frontend,
            kick,
            _call: call,
        }
    }

    /// Takes the ring's base for a save, which answers only once every
    /// request taken is answered.
    fn save(self) -> u16 {
        let base = self.frontend.get_vring_base(0).expect("the base");
        u16::try_from(base).expect("a base")
    }
}

/// Serves the disk to this process's vmm, as a new attachment: its number.
fn attach(runtime: &tokio::runtime::Handle, storage: &StorageClient<Channel>) -> u64 {
    runtime
        .block_on(storage.clone().attach(AttachRequest {
            volume: "disk-carry".to_owned(),
            r#as: "data".to_owned(),
        }))
        .expect("the disk is served")
        .into_inner()
        .attachment
}

/// Saves and carries the machine on, `rounds` times, each save made while
/// writes are in flight (handed over and kicked just before): at each save
/// the base the server answers is the ring's used index, every request it
/// took answered; over all of them every write is answered exactly once.
#[tokio::test]
async fn a_machine_saved_with_writes_in_flight_and_carried_on_loses_none() {
    const ROUNDS: usize = 40;
    let server = Server::start().await;
    let worker = server.talk().await;
    let answering = tokio::spawn(answer_everything(worker, 256 << 20));
    let socket = virtax_storage::vhost_socket(&server.blocks(), &"disk-carry".into());
    let handed = tokio::task::spawn_blocking({
        let storage = server.storage();
        let socket = socket.clone();
        move || {
            let runtime = tokio::runtime::Handle::current();
            let mut machine = Machine::new();
            let mut base = 0u16;
            let mut in_flight_at_saves = 0usize;
            for round in 0..ROUNDS {
                let number = attach(&runtime, &storage);
                let vmm = Vmm::connect(&socket, &machine, base);
                // Some rounds run a while, the last writes always just
                // handed over when the save comes.
                for _ in 0..(round % 4) * 20 {
                    machine.reap();
                    if machine.hand_over() {
                        vmm.kick.write(1).expect("kicked");
                    }
                    std::thread::sleep(Duration::from_micros(200));
                }
                machine.reap();
                machine.hand_over();
                vmm.kick.write(1).expect("kicked");
                in_flight_at_saves += machine.in_flight.len();
                base = vmm.save();
                let used: u16 = machine.memory.read_obj(GuestAddress(USED + 2)).expect("read");
                assert_eq!(
                    base, used,
                    "round {round}: the base answered is the used index: nothing taken is unanswered"
                );
                machine.reap();
                // The vmm that saved ends, as one does once another carries
                // the machine on: the storage server ends its session.
                drop(runtime.block_on(storage.clone().detach(DetachRequest {
                    volume: "disk-carry".to_owned(),
                    attachment: number,
                })));
            }
            // The last vmm takes what the last save left in the ring.
            attach(&runtime, &storage);
            let vmm = Vmm::connect(&socket, &machine, base);
            vmm.kick.write(1).expect("kicked");
            let waited = std::time::Instant::now();
            while !machine.in_flight.is_empty() {
                assert!(
                    waited.elapsed() < PATIENCE,
                    "writes still in flight: {:?}",
                    machine.in_flight
                );
                std::thread::sleep(Duration::from_millis(1));
                machine.reap();
            }
            vmm.save();
            (machine, in_flight_at_saves)
        }
    })
    .await
    .expect("the machine ran");
    let (machine, in_flight_at_saves) = handed;
    answering.abort();
    let twice: Vec<(&u64, &u32)> = machine.answered.iter().filter(|(_, n)| **n != 1).collect();
    eprintln!(
        "{} writes over {ROUNDS} saves, {in_flight_at_saves} in flight as the saves came",
        machine.next_write
    );
    assert!(twice.is_empty(), "answered more than once: {twice:?}");
    assert_eq!(
        machine.answered.len() as u64,
        machine.next_write,
        "every write handed over is answered"
    );
    assert!(
        in_flight_at_saves > ROUNDS,
        "the saves came with writes in flight"
    );
    server.stop().await;
}
