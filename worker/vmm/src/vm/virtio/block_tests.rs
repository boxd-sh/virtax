//! A request of the file-backed block is served only through a chain whose
//! header the device reads, whose status it writes, and whose data goes the
//! way the request does; nothing is written into the machine otherwise.

use std::io::Write as _;

use virtio_bindings::bindings::virtio_ring::VRING_DESC_F_WRITE;
use virtio_queue::desc::split::Descriptor;
use vm_memory::{Bytes, GuestAddress, GuestMemoryMmap};

use super::*;

const WRITES: u16 = VRING_DESC_F_WRITE as u16;
const HEADER_AT: u64 = 0x100;
const DATA_AT: u64 = 0x1000;
const STATUS_AT: u64 = 0x2000;

fn memory() -> GuestMemoryMmap {
    GuestMemoryMmap::from_ranges(&[(GuestAddress(0), 0x10000)]).expect("memory")
}

/// A disk of eight sectors, each filled with its number.
fn disk() -> (tempfile::NamedTempFile, File) {
    let mut written = tempfile::NamedTempFile::new().expect("a file");
    for sector in 0..8u8 {
        written
            .write_all(&[sector; SECTOR as usize])
            .expect("written");
    }
    let file = written.reopen().expect("reopened");
    (written, file)
}

fn read_request(memory: &GuestMemoryMmap, sector: u64) {
    memory.write_obj(0u32, GuestAddress(HEADER_AT)).unwrap();
    memory
        .write_obj(sector, GuestAddress(HEADER_AT + 8))
        .unwrap();
    memory.write_obj(0xffu8, GuestAddress(STATUS_AT)).unwrap();
}

fn status(memory: &GuestMemoryMmap) -> u8 {
    memory.read_obj(GuestAddress(STATUS_AT)).unwrap()
}

fn chain(header: Descriptor, data: Descriptor, status: Descriptor) -> [Descriptor; 3] {
    [header, data, status]
}

#[test]
fn a_well_made_read_is_answered_with_its_sector_and_its_status() {
    let memory = memory();
    let (_kept, file) = disk();
    read_request(&memory, 3);
    let used = handle(
        &memory,
        &file,
        8,
        &[0; ID_BYTES],
        &chain(
            Descriptor::new(HEADER_AT, 16, 0, 0),
            Descriptor::new(DATA_AT, SECTOR as u32, WRITES, 0),
            Descriptor::new(STATUS_AT, 1, WRITES, 0),
        ),
    );
    assert_eq!(used, SECTOR as u32 + 1);
    assert_eq!(status(&memory), Status::Done as u8);
    assert_eq!(memory.read_obj::<u8>(GuestAddress(DATA_AT)).unwrap(), 3);
}

#[test]
fn a_chain_whose_header_or_status_is_not_as_the_device_needs_is_left_unanswered() {
    let memory = memory();
    let (_kept, file) = disk();
    for (name, header, status_descriptor) in [
        (
            "a header too short",
            Descriptor::new(HEADER_AT, 12, 0, 0),
            Descriptor::new(STATUS_AT, 1, WRITES, 0),
        ),
        (
            "a header the device would write",
            Descriptor::new(HEADER_AT, 16, WRITES, 0),
            Descriptor::new(STATUS_AT, 1, WRITES, 0),
        ),
        (
            "an empty status",
            Descriptor::new(HEADER_AT, 16, 0, 0),
            Descriptor::new(STATUS_AT, 0, WRITES, 0),
        ),
        (
            "a status the device would only read",
            Descriptor::new(HEADER_AT, 16, 0, 0),
            Descriptor::new(STATUS_AT, 1, 0, 0),
        ),
        (
            "a header at the top of the addresses",
            Descriptor::new(u64::MAX - 7, 16, 0, 0),
            Descriptor::new(STATUS_AT, 1, WRITES, 0),
        ),
        (
            "a status past the top of the addresses",
            Descriptor::new(HEADER_AT, 16, 0, 0),
            Descriptor::new(u64::MAX, 2, WRITES, 0),
        ),
    ] {
        read_request(&memory, 3);
        memory.write_obj(0u8, GuestAddress(DATA_AT)).unwrap();
        let used = handle(
            &memory,
            &file,
            8,
            &[0; ID_BYTES],
            &chain(
                header,
                Descriptor::new(DATA_AT, SECTOR as u32, WRITES, 0),
                status_descriptor,
            ),
        );
        assert_eq!(used, 0, "{name}");
        assert_eq!(status(&memory), 0xff, "{name}: no status written");
        assert_eq!(
            memory.read_obj::<u8>(GuestAddress(DATA_AT)).unwrap(),
            0,
            "{name}: nothing read into the machine"
        );
    }
}

#[test]
fn data_that_goes_against_its_request_fails_it_and_moves_nothing() {
    let memory = memory();
    let (_kept, file) = disk();
    read_request(&memory, 3);
    memory.write_obj(0u8, GuestAddress(DATA_AT)).unwrap();
    let used = handle(
        &memory,
        &file,
        8,
        &[0; ID_BYTES],
        &chain(
            Descriptor::new(HEADER_AT, 16, 0, 0),
            Descriptor::new(DATA_AT, SECTOR as u32, 0, 0),
            Descriptor::new(STATUS_AT, 1, WRITES, 0),
        ),
    );
    assert_eq!(used, 1, "only the status");
    assert_eq!(status(&memory), Status::Failed as u8);
    assert_eq!(memory.read_obj::<u8>(GuestAddress(DATA_AT)).unwrap(), 0);
    memory.write_obj(1u32, GuestAddress(HEADER_AT)).unwrap();
    let used = handle(
        &memory,
        &file,
        8,
        &[0; ID_BYTES],
        &chain(
            Descriptor::new(HEADER_AT, 16, 0, 0),
            Descriptor::new(DATA_AT, SECTOR as u32, WRITES, 0),
            Descriptor::new(STATUS_AT, 1, WRITES, 0),
        ),
    );
    assert_eq!(used, 1);
    assert_eq!(
        status(&memory),
        Status::Failed as u8,
        "a write from a descriptor the device writes"
    );
}
