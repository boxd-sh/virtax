use virtio_queue::QueueT;
use virtio_queue::mock::MockSplitQueue;
use vm_memory::{Bytes, GuestAddress, GuestMemoryMmap};

use super::reachable;

#[test]
fn a_ring_that_says_more_requests_wait_than_it_holds_is_broken_until_set_up_again() {
    let memory = GuestMemoryMmap::<()>::from_ranges(&[(GuestAddress(0), 0x10000)]).unwrap();
    let mock = MockSplitQueue::new(&memory, 16);
    let mut queue = mock.create_queue::<virtio_queue::Queue>().unwrap();
    assert!(reachable(&mut queue, &memory), "an empty ring is followed");

    memory
        .write_obj(16u16, GuestAddress(mock.avail_addr().0 + 2))
        .unwrap();
    assert!(reachable(&mut queue, &memory), "a full ring is followed");

    memory
        .write_obj(16u16 + 7, GuestAddress(mock.avail_addr().0 + 2))
        .unwrap();
    assert!(
        !reachable(&mut queue, &memory),
        "a ring out of reach is broken"
    );
    assert!(!queue.ready(), "a broken queue is not ready");
    memory
        .write_obj(1u16, GuestAddress(mock.avail_addr().0 + 2))
        .unwrap();
    assert!(
        !reachable(&mut queue, &memory),
        "a broken queue takes nothing, whatever the guest writes next"
    );

    queue.set_ready(true);
    assert!(
        reachable(&mut queue, &memory),
        "a queue set up again is followed"
    );
}

const SIZE: u16 = 16;
const TABLE: u64 = 0x1000;
const AVAILABLE: u64 = 0x2000;
const USED: u64 = 0x3000;
const INDIRECT: u64 = 0x10000;

/// A queue of `SIZE` places whose ring holds `heads` as requests waiting.
fn queue_with(memory: &GuestMemoryMmap, heads: &[u16]) -> virtio_queue::Queue {
    let mut queue = virtio_queue::Queue::new(SIZE).unwrap();
    queue.set_desc_table_address(Some(TABLE as u32), Some(0));
    queue.set_avail_ring_address(Some(AVAILABLE as u32), Some(0));
    queue.set_used_ring_address(Some(USED as u32), Some(0));
    queue.set_ready(true);
    for (index, head) in heads.iter().enumerate() {
        memory
            .write_obj(*head, GuestAddress(AVAILABLE + 4 + index as u64 * 2))
            .unwrap();
    }
    memory
        .write_obj(
            u16::try_from(heads.len()).unwrap(),
            GuestAddress(AVAILABLE + 2),
        )
        .unwrap();
    queue
}

/// Writes descriptor `index` of the table at `table`.
fn descriptor(
    memory: &GuestMemoryMmap,
    table: u64,
    index: u64,
    at: u64,
    len: u32,
    flags: u16,
    next: u16,
) {
    let place = GuestAddress(table + index * 16);
    memory.write_obj(at, place).unwrap();
    memory.write_obj(len, GuestAddress(place.0 + 8)).unwrap();
    memory.write_obj(flags, GuestAddress(place.0 + 12)).unwrap();
    memory.write_obj(next, GuestAddress(place.0 + 14)).unwrap();
}

/// A request whose one descriptor is an indirect table of `parts` parts.
fn indirect(memory: &GuestMemoryMmap, parts: u32) -> virtio_queue::Queue {
    descriptor(memory, TABLE, 0, INDIRECT, parts * 16, 4, 0);
    for part in 0..u64::from(parts) {
        let next = u16::try_from((part + 1) % u64::from(parts)).unwrap();
        let flags = if part + 1 < u64::from(parts) { 1 } else { 0 };
        descriptor(memory, INDIRECT, part, 0x8000, 16, flags, next);
    }
    queue_with(memory, &[0])
}

/// What the device reads of the request at the head of `queue`, as each
/// device reads it: how many parts it read, and whether the queue then
/// stopped as a ring written wrong.
fn read(memory: &GuestMemoryMmap, mut queue: virtio_queue::Queue) -> (usize, bool) {
    let stop = super::Stop::new().unwrap();
    let mut pass = super::Pass::budgeted(&stop, &queue);
    let chain = pass.next(&mut queue, memory).expect("a request");
    let read = match super::parts(chain, queue.size()) {
        Some(parts) => parts.len(),
        None => {
            super::wrong(
                &mut queue,
                "a request links more parts than the queue has places",
            );
            usize::from(queue.size())
        }
    };
    (read, !queue.ready())
}

#[test]
fn a_request_of_as_many_parts_as_its_queue_has_places_is_read_whole() {
    let memory = GuestMemoryMmap::<()>::from_ranges(&[(GuestAddress(0), 0x200000)]).unwrap();
    assert_eq!(
        read(&memory, indirect(&memory, u32::from(SIZE))),
        (usize::from(SIZE), false)
    );
}

#[test]
fn a_request_of_one_part_more_than_its_queue_has_places_stops_the_queue() {
    let memory = GuestMemoryMmap::<()>::from_ranges(&[(GuestAddress(0), 0x200000)]).unwrap();
    assert_eq!(
        read(&memory, indirect(&memory, u32::from(SIZE) + 1)),
        (usize::from(SIZE), true)
    );
}

#[test]
fn a_request_whose_table_says_65535_parts_stops_the_queue_after_reading_one_past_its_places() {
    let memory = GuestMemoryMmap::<()>::from_ranges(&[(GuestAddress(0), 0x200000)]).unwrap();
    assert_eq!(
        read(&memory, indirect(&memory, 65_535)),
        (usize::from(SIZE), true)
    );
}

/// A pass takes no more requests than its queue has places, however many
/// the ring holds, and says its budget is spent; told to stop, it takes none.
#[test]
fn a_pass_takes_at_most_its_queue_s_places_and_none_once_told_to_stop() {
    let memory = GuestMemoryMmap::<()>::from_ranges(&[(GuestAddress(0), 0x200000)]).unwrap();
    for index in 0..u64::from(SIZE) {
        descriptor(&memory, TABLE, index, 0x8000, 16, 0, 0);
    }
    let heads: Vec<u16> = (0..SIZE).collect();
    let mut queue = queue_with(&memory, &heads);
    let stop = super::Stop::new().unwrap();
    let mut pass = super::Pass::budgeted(&stop, &queue);
    let mut taken = 0;
    while pass.next(&mut queue, &memory).is_some() {
        taken += 1;
    }
    assert_eq!(taken, SIZE);
    assert!(
        !pass.spent(),
        "a ring emptied within the budget does not spend it"
    );

    let mut queue = queue_with(&memory, &heads);
    memory.write_obj(SIZE, GuestAddress(AVAILABLE + 2)).unwrap();
    let mut pass = super::Pass::budgeted(&stop, &queue);
    for _ in 0..SIZE / 2 {
        assert!(pass.next(&mut queue, &memory).is_some());
    }
    stop.set();
    assert!(
        pass.next(&mut queue, &memory).is_none(),
        "a pass told to stop takes no more"
    );
    assert!(!pass.spent(), "a pass that stops has not spent its budget");
}
