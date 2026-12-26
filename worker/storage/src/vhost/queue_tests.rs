use std::cell::RefCell;

use virtio_queue::{Queue, QueueT};
use vm_memory::{Bytes as _, GuestAddress, GuestMemoryMmap};

use super::{Broken, chain_at, pass};

const SIZE: u16 = 8;
const TABLE: u64 = 0x0;
const AVAILABLE: u64 = 0x1000;
const USED: u64 = 0x2000;
const INDIRECT: u64 = 0x10000;
const BUFFERS: u64 = 0x20000;
const NEXT: u16 = 1;
const WRITE: u16 = 2;
const REFERS: u16 = 4;

thread_local! {
    static POPPED: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
}

/// Called by a pass after each request it takes: the guest's hand, for a
/// test that writes the ring while a pass runs.
pub(super) fn popped() {
    POPPED.with(|popped| {
        if let Some(hand) = popped.borrow_mut().as_mut() {
            hand();
        }
    });
}

fn memory() -> GuestMemoryMmap {
    GuestMemoryMmap::from_ranges(&[(GuestAddress(0), 0x40000)]).expect("memory")
}

fn queue() -> Queue {
    let mut queue = Queue::new(SIZE).expect("a queue");
    queue.set_size(SIZE);
    queue.set_desc_table_address(Some(TABLE as u32), Some(0));
    queue.set_avail_ring_address(Some(AVAILABLE as u32), Some(0));
    queue.set_used_ring_address(Some(USED as u32), Some(0));
    queue.set_ready(true);
    queue
}

fn descriptor(memory: &GuestMemoryMmap, at: u64, addr: u64, len: u32, flags: u16, next: u16) {
    memory.write_obj(addr, GuestAddress(at)).expect("written");
    memory
        .write_obj(len, GuestAddress(at + 8))
        .expect("written");
    memory
        .write_obj(flags, GuestAddress(at + 12))
        .expect("written");
    memory
        .write_obj(next, GuestAddress(at + 14))
        .expect("written");
}

/// Offers head `head` as the guest's `index`th request and says so.
fn offer(memory: &GuestMemoryMmap, index: u16, head: u16) {
    let slot = AVAILABLE + 4 + u64::from(index % SIZE) * 2;
    memory.write_obj(head, GuestAddress(slot)).expect("written");
    memory
        .write_obj(index.wrapping_add(1), GuestAddress(AVAILABLE + 2))
        .expect("written");
}

/// A guest that goes on offering requests as fast as a pass takes them,
/// never more than a ring ahead of it, is carried out a ring's worth at a
/// time: a pass takes at most the ring's size and says more wait.
#[test]
fn a_pass_takes_at_most_a_ring_s_worth_whatever_the_guest_goes_on_writing() {
    let memory = memory();
    for head in 0..SIZE {
        let at = TABLE + u64::from(head) * 16;
        descriptor(&memory, at, BUFFERS + u64::from(head) * 512, 512, WRITE, 0);
    }
    for index in 0..SIZE {
        offer(&memory, index, index);
    }
    let mut queue = queue();
    let hand = memory.clone();
    let mut offered = SIZE;
    POPPED.with(|popped| {
        *popped.borrow_mut() = Some(Box::new(move || {
            if offered < 10 * SIZE {
                offer(&hand, offered, offered % SIZE);
                offered += 1;
            }
        }));
    });
    let (taken, more) = pass(&mut queue, &memory).expect("a pass");
    POPPED.with(|popped| *popped.borrow_mut() = None);
    assert_eq!(taken.len(), usize::from(SIZE), "a ring's worth in a pass");
    assert!(more, "and more said to wait");
}

/// Writes at head 0 an indirect table of `entries` descriptors, the first
/// `chained` of them one chain.
fn indirect(memory: &GuestMemoryMmap, entries: u16, chained: u16) {
    descriptor(memory, TABLE, INDIRECT, u32::from(entries) * 16, REFERS, 0);
    for at in 0..entries {
        let flags = match at + 1 < chained {
            true => WRITE | NEXT,
            false => WRITE,
        };
        descriptor(
            memory,
            INDIRECT + u64::from(at) * 16,
            BUFFERS + u64::from(at) * 512,
            512,
            flags,
            at + 1,
        );
    }
}

/// A request whose chain, through an indirect table, is longer than the ring
/// is one no guest may write: the queue is broken, and nothing of it is
/// collected past the ring's length.
#[test]
fn a_chain_longer_than_its_ring_breaks_the_queue() {
    let memory = memory();
    indirect(&memory, 64, 64);
    offer(&memory, 0, 0);
    let mut queue = queue();
    match pass(&mut queue, &memory) {
        Err(Broken::Chain {
            head: 0,
            size: SIZE,
        }) => {}
        other => panic!(
            "the queue is broken: {:?}",
            other.map(|(taken, more)| (taken.len(), more))
        ),
    }
}

/// A request taken again from the vmm's region is held to the same length:
/// an indirect table larger than the ring may hold a chain as long as the
/// ring, not longer.
#[test]
fn a_chain_taken_again_is_no_longer_than_its_ring() {
    let memory = memory();
    indirect(&memory, 64, 64);
    assert!(
        chain_at(&memory, TABLE, SIZE, 0).is_none(),
        "longer than the ring"
    );
    indirect(&memory, 64, SIZE);
    assert_eq!(
        chain_at(&memory, TABLE, SIZE, 0).map(|chain| chain.len()),
        Some(usize::from(SIZE)),
        "as long as the ring, in a larger table"
    );
}
