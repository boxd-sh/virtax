use super::*;

/// A BTF of the few types an `sk_buff` needs here, as the kernel writes
/// them: `head` and `data` pointers, `csum_start` in an anonymous struct of
/// an anonymous union, and `ip_summed` two bits of a struct with bitfields.
/// `summed` names the bitfield, so that one without it can be made.
fn btf(summed: &str) -> Vec<u8> {
    let mut strings = vec![0_u8];
    let mut name = |text: &str| {
        let at = u32::try_from(strings.len()).expect("small");
        strings.extend(text.as_bytes());
        strings.push(0);
        at
    };
    let (u8_name, u16_name, u32_name) = (name("__u8"), name("__u16"), name("__u32"));
    let (skb, head, data) = (name("sk_buff"), name("head"), name("data"));
    let (start, offset, csum, ip_summed) = (
        name("csum_start"),
        name("csum_offset"),
        name("csum"),
        name(summed),
    );
    let mut types = Vec::new();
    let mut kind = |name: u32, kind: u32, flag: bool, vlen: u32, size: u32, trailing: &[u32]| {
        types.extend(name.to_le_bytes());
        types.extend(((u32::from(flag) << 31) | (kind << 24) | vlen).to_le_bytes());
        types.extend(size.to_le_bytes());
        for word in trailing {
            types.extend(word.to_le_bytes());
        }
    };
    // 1: __u8, 2: __u16, 3: __u32, 4: a pointer to __u8.
    kind(u8_name, KIND_INT, false, 0, 1, &[8]);
    kind(u16_name, KIND_INT, false, 0, 2, &[16]);
    kind(u32_name, KIND_INT, false, 0, 4, &[32]);
    kind(0, KIND_PTR, false, 0, 1, &[]);
    // 5: struct { __u16 csum_start; __u16 csum_offset; }
    kind(0, KIND_STRUCT, false, 2, 4, &[start, 2, 0, offset, 2, 16]);
    // 6: union { __u32 csum; struct 5; }
    kind(0, KIND_UNION, false, 2, 4, &[csum, 3, 0, 0, 5, 0]);
    // 7: struct { __u8 pad:5; __u8 ip_summed:2; } with bitfields.
    kind(0, KIND_STRUCT, true, 1, 1, &[ip_summed, 1, (2 << 24) | 5]);
    // 8: sk_buff: union 6 at byte 16, struct 7 at byte 20, head at 24, data at 32.
    kind(
        skb,
        KIND_STRUCT,
        false,
        4,
        40,
        &[0, 6, 128, 0, 7, 160, head, 4, 192, data, 4, 256],
    );
    let mut bytes = Vec::new();
    bytes.extend(MAGIC.to_le_bytes());
    bytes.extend([1, 0]);
    bytes.extend(24_u32.to_le_bytes());
    bytes.extend(0_u32.to_le_bytes());
    bytes.extend(u32::try_from(types.len()).expect("small").to_le_bytes());
    bytes.extend(u32::try_from(types.len()).expect("small").to_le_bytes());
    bytes.extend(u32::try_from(strings.len()).expect("small").to_le_bytes());
    bytes.extend(types);
    bytes.extend(strings);
    bytes
}

/// The fields are found through the anonymous unions and structs, the
/// bitfield's bits among them; a record without one of them gives none.
#[test]
fn a_kernels_record_of_a_packet_is_read_from_its_btf_through_its_anonymous_members() {
    assert_eq!(
        layout_in(&btf("ip_summed")),
        Some(SkbLayout {
            known: 1,
            summed_mask: 0b0110_0000,
            summed_shift: 5,
            _pad: 0,
            summed: 20,
            csum_start: 16,
            head: 24,
            data: 32,
        })
    );
    assert_eq!(layout_in(&btf("something_else")), None);
    assert_eq!(layout_in(b"not a btf"), None);
}

/// A kernel locked down against reads of its memory, and one without BTF,
/// give none.
#[test]
fn a_kernel_locked_down_or_without_btf_gives_no_layout() {
    let kept = tempfile::tempdir().expect("a directory");
    let vmlinux = kept.path().join("vmlinux");
    let lockdown = kept.path().join("lockdown");
    std::fs::write(&vmlinux, btf("ip_summed")).expect("written");
    std::fs::write(&lockdown, "none [integrity] confidentiality\n").expect("written");
    assert!(layout_here(&vmlinux, &lockdown).is_ok());
    std::fs::write(&lockdown, "none integrity [confidentiality]\n").expect("written");
    assert!(layout_here(&vmlinux, &lockdown).is_err());
    assert!(layout_here(&kept.path().join("none"), &kept.path().join("none")).is_err());
}
