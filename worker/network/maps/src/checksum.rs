//! A UDP datagram a program rewrites while the kernel still has a checksum to
//! finish in it for a header further in: what a tunnel sends when its outer
//! checksum is finished and its inner one left to the card (local checksum
//! offload), as a virtual machine's or a container's card does on the
//! computer it runs on. The kernel's helper for a changed checksum takes the
//! UDP checksum of such a packet for the one still to be finished, and
//! leaves it wrong: so the program finishes the change itself. Nothing of
//! the kind is read for any other packet.

/// Where the running kernel's own record of a packet keeps what
/// [`partial_elsewhere`] reads, as the kernel's BTF says: the byte and bits
/// of its checksum's state, where the checksum it has still to finish
/// starts, and where the packet's buffer and its data begin. `known` is 0
/// when the worker found none of it, and then nothing is read.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SkbLayout {
    pub known: u8,
    pub summed_mask: u8,
    pub summed_shift: u8,
    pub _pad: u8,
    pub summed: u16,
    pub csum_start: u16,
    pub head: u16,
    pub data: u16,
}

/// The state of a packet whose checksum at `csum_start` is still to be
/// finished (the kernel's CHECKSUM_PARTIAL).
pub const PARTIAL: u8 = 3;

/// The name of the programs' [`SkbLayout`], set as they load.
pub const LAYOUT: &str = "VIRTAX_SKB";

/// Whether the packet is one whose checksum still to be finished is not the
/// one of the transport header at `transport` (an offset from where the
/// program's packet begins): its own is finished then. `read` reads `bytes`
/// at an offset of the kernel's record of the packet; a read that fails
/// says no, and the packet goes as before.
#[inline(always)]
pub fn partial_elsewhere(
    layout: &SkbLayout,
    transport: usize,
    mut read: impl FnMut(u16, &mut [u8]) -> bool,
) -> bool {
    if layout.known == 0 {
        return false;
    }
    let mut summed = [0_u8; 1];
    if !read(layout.summed, &mut summed)
        || (summed[0] & layout.summed_mask) >> layout.summed_shift != PARTIAL
    {
        return false;
    }
    let mut start = [0_u8; 2];
    let mut head = [0_u8; 8];
    let mut data = [0_u8; 8];
    if !(read(layout.csum_start, &mut start)
        && read(layout.head, &mut head)
        && read(layout.data, &mut data))
    {
        return false;
    }
    let headroom = u64::from_ne_bytes(data).wrapping_sub(u64::from_ne_bytes(head));
    let start = u64::from(u16::from_ne_bytes(start)).wrapping_sub(headroom);
    start != transport as u64
}

/// The finished ones'-complement checksum `sum` once the 16-bit words `from`
/// have become `to` (RFC 1624: HC' = ~(~HC + ~m + m')), each word as it
/// stands in the packet, read big-endian. A UDP checksum that comes to 0 is
/// written as 0xffff, 0 meaning none.
#[inline(always)]
pub fn finished(sum: u16, from: &[u16], to: &[u16]) -> u16 {
    let mut total = u32::from(!sum);
    for word in from {
        total += u32::from(!*word);
    }
    for word in to {
        total += u32::from(*word);
    }
    total = (total & 0xffff) + (total >> 16);
    total = (total & 0xffff) + (total >> 16);
    match !(total as u16) {
        0 => 0xffff,
        changed => changed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum(words: &[u16]) -> u16 {
        let mut total: u32 = words.iter().map(|word| u32::from(*word)).sum();
        while total > 0xffff {
            total = (total & 0xffff) + (total >> 16);
        }
        !(total as u16)
    }

    /// A checksum changed word by word is the one made anew over the changed
    /// words, a zero written as 0xffff.
    #[test]
    fn a_finished_checksum_changed_is_the_one_made_anew() {
        let before = [
            0xc633, 0x6409, 0xcb00, 0x710a, 0x9c40, 0x1e61, 0x0011, 0x0040,
        ];
        let mut after = before;
        after[2..4].copy_from_slice(&[0x0a01, 0x0203]);
        after[5] = 0x270f;
        let changed = finished(sum(&before), &before[2..6], &after[2..6]);
        let made = match sum(&after) {
            0 => 0xffff,
            made => made,
        };
        assert_eq!(changed, made);
        assert_eq!(finished(0x0000, &[0x1234], &[0x1234]), 0xffff);
    }

    /// Only a packet left for a checksum other than its own transport
    /// header's is taken for one; nothing is read where nothing is known,
    /// and a failed read says no.
    #[test]
    fn only_a_packet_left_for_another_headers_checksum_is_taken_for_one() {
        let layout = SkbLayout {
            known: 1,
            summed_mask: 0b0110_0000,
            summed_shift: 5,
            summed: 128,
            csum_start: 152,
            head: 200,
            data: 208,
            ..SkbLayout::default()
        };
        let record = |state: u8, start: u16| {
            move |at: u16, bytes: &mut [u8]| {
                let value: &[u8] = match at {
                    128 => &[state << 5],
                    152 => &start.to_ne_bytes(),
                    200 => &0x1000_u64.to_ne_bytes(),
                    208 => &0x1040_u64.to_ne_bytes(),
                    _ => return false,
                };
                bytes.copy_from_slice(value);
                true
            }
        };
        assert!(partial_elsewhere(&layout, 34, record(PARTIAL, 64 + 84)));
        assert!(!partial_elsewhere(&layout, 34, record(PARTIAL, 64 + 34)));
        assert!(!partial_elsewhere(&layout, 34, record(1, 64 + 84)));
        assert!(!partial_elsewhere(
            &SkbLayout::default(),
            34,
            |_: u16, _: &mut [u8]| panic!("read where nothing is known")
        ));
        assert!(!partial_elsewhere(&layout, 34, |_: u16, _: &mut [u8]| {
            false
        }));
    }
}
