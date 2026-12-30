//! Where the running kernel keeps, in its record of a packet, what the
//! packet programs read to finish a UDP checksum the kernel's own helper
//! would leave wrong ([`virtax_network_maps::checksum`]): read from the
//! kernel's BTF at the programs' load. A kernel without BTF, one whose
//! record lacks a field or has it otherwise, and one locked down against
//! reads of its memory give none, and the programs then read nothing and
//! work as they always did.

use std::path::Path;

use tracing::{info, warn};
use virtax_network_maps::checksum::SkbLayout;

const VMLINUX: &str = "/sys/kernel/btf/vmlinux";
const LOCKDOWN: &str = "/sys/kernel/security/lockdown";

const MAGIC: u16 = 0xeb9f;
const KIND_INT: u32 = 1;
const KIND_PTR: u32 = 2;
const KIND_ARRAY: u32 = 3;
const KIND_STRUCT: u32 = 4;
const KIND_UNION: u32 = 5;
const KIND_ENUM: u32 = 6;
const KIND_TYPEDEF: u32 = 8;
const KIND_VOLATILE: u32 = 9;
const KIND_CONST: u32 = 10;
const KIND_RESTRICT: u32 = 11;
const KIND_FUNC_PROTO: u32 = 13;
const KIND_VAR: u32 = 14;
const KIND_DATASEC: u32 = 15;
const KIND_DECL_TAG: u32 = 17;
const KIND_TYPE_TAG: u32 = 18;
const KIND_ENUM64: u32 = 19;

/// The layout of this host's kernel, said once: found, or why not.
pub(crate) fn of_this_host() -> SkbLayout {
    match layout_here(Path::new(VMLINUX), Path::new(LOCKDOWN)) {
        Ok(layout) => {
            info!(
                "a UDP datagram through a public port that a tunnel on the sender's own computer left with its inner checksum to finish has its outer checksum finished by the programs"
            );
            layout
        }
        Err(why) => {
            warn!(
                why,
                "a UDP datagram through a public port that a tunnel on the sender's own computer left with its inner checksum to finish keeps the outer checksum the kernel gives it, which is wrong: such a tunnel works with its outer checksum off"
            );
            SkbLayout::default()
        }
    }
}

fn layout_here(vmlinux: &Path, lockdown: &Path) -> Result<SkbLayout, &'static str> {
    if std::fs::read_to_string(lockdown).is_ok_and(|said| said.contains("[confidentiality]")) {
        return Err("the kernel is locked down against reads of its own memory");
    }
    let btf = std::fs::read(vmlinux).map_err(|_| "the kernel has no BTF")?;
    layout_in(&btf).ok_or(
        "the kernel's BTF does not say where its record of a packet keeps its checksum's state",
    )
}

struct Type<'a> {
    name: u32,
    kind: u32,
    kind_flag: bool,
    size_or_type: u32,
    members: &'a [u8],
    vlen: usize,
}

struct Btf<'a> {
    types: Vec<Type<'a>>,
    strings: &'a [u8],
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

impl<'a> Btf<'a> {
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        if u16_at(bytes, 0)? != MAGIC {
            return None;
        }
        let header = usize::try_from(u32_at(bytes, 4)?).ok()?;
        let field = |at: usize| u32_at(bytes, at).and_then(|value| usize::try_from(value).ok());
        let (type_at, type_length) = (header + field(8)?, field(12)?);
        let (string_at, string_length) = (header + field(16)?, field(20)?);
        let section = bytes.get(type_at..type_at + type_length)?;
        let strings = bytes.get(string_at..string_at + string_length)?;
        // Type 0 is void: the first one listed is 1.
        let mut types = vec![Type {
            name: 0,
            kind: 0,
            kind_flag: false,
            size_or_type: 0,
            members: &[],
            vlen: 0,
        }];
        let mut at = 0;
        while at < section.len() {
            let name = u32_at(section, at)?;
            let info = u32_at(section, at + 4)?;
            let size_or_type = u32_at(section, at + 8)?;
            let vlen = usize::try_from(info & 0xffff).ok()?;
            let kind = (info >> 24) & 0x1f;
            let trailing = match kind {
                KIND_INT | KIND_VAR | KIND_DECL_TAG => 4,
                KIND_ARRAY => 12,
                KIND_STRUCT | KIND_UNION | KIND_DATASEC | KIND_ENUM64 => vlen * 12,
                KIND_ENUM | KIND_FUNC_PROTO => vlen * 8,
                _ => 0,
            };
            let members = section.get(at + 12..at + 12 + trailing)?;
            types.push(Type {
                name,
                kind,
                kind_flag: info >> 31 == 1,
                size_or_type,
                members,
                vlen,
            });
            at += 12 + trailing;
        }
        Some(Self { types, strings })
    }

    fn name(&self, at: u32) -> &[u8] {
        let rest = self.strings.get(at as usize..).unwrap_or_default();
        &rest[..rest
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(rest.len())]
    }

    /// The type `id` is, through its typedefs and qualifiers.
    fn resolved(&self, mut id: u32) -> Option<&Type<'a>> {
        for _ in 0..32 {
            let found = self.types.get(id as usize)?;
            match found.kind {
                KIND_TYPEDEF | KIND_VOLATILE | KIND_CONST | KIND_RESTRICT | KIND_TYPE_TAG => {
                    id = found.size_or_type;
                }
                _ => return Some(found),
            }
        }
        None
    }

    /// Where `wanted` is in the struct or union `of`, in bits from its start,
    /// with its bitfield's size (0 when it is none) and its type: its own
    /// members first, then those of the anonymous ones within.
    fn member(&self, of: &Type<'a>, wanted: &[u8]) -> Option<(u32, u32, &Type<'a>)> {
        let each = |at: usize| {
            let name = u32_at(of.members, at * 12)?;
            let id = u32_at(of.members, at * 12 + 4)?;
            let offset = u32_at(of.members, at * 12 + 8)?;
            let (bits, size) = match of.kind_flag {
                true => (offset & 0x00ff_ffff, offset >> 24),
                false => (offset, 0),
            };
            Some((name, id, bits, size))
        };
        for at in 0..of.vlen {
            let (name, id, bits, size) = each(at)?;
            if name != 0 && self.name(name) == wanted {
                return Some((bits, size, self.resolved(id)?));
            }
        }
        for at in 0..of.vlen {
            let (name, id, bits, _) = each(at)?;
            let inner = self.resolved(id)?;
            if name == 0
                && matches!(inner.kind, KIND_STRUCT | KIND_UNION)
                && let Some((within, size, found)) = self.member(inner, wanted)
            {
                return Some((bits + within, size, found));
            }
        }
        None
    }
}

fn layout_in(bytes: &[u8]) -> Option<SkbLayout> {
    let btf = Btf::parse(bytes)?;
    let skb = btf
        .types
        .iter()
        .find(|found| found.kind == KIND_STRUCT && btf.name(found.name) == b"sk_buff")?;
    let byte = |bits: u32| u16::try_from(bits / 8).ok();
    let (summed, summed_size, _) = btf.member(skb, b"ip_summed")?;
    let (start, _, start_type) = btf.member(skb, b"csum_start")?;
    let (head, _, head_type) = btf.member(skb, b"head")?;
    let (data, _, data_type) = btf.member(skb, b"data")?;
    let whole = |bits: u32| bits.is_multiple_of(8);
    if summed_size != 2
        || summed % 8 > 6
        || !(whole(start) && whole(head) && whole(data))
        || !(start_type.kind == KIND_INT && start_type.size_or_type == 2)
        || head_type.kind != KIND_PTR
        || data_type.kind != KIND_PTR
        || size_of::<usize>() != 8
    {
        return None;
    }
    let shift = u8::try_from(summed % 8).ok()?;
    Some(SkbLayout {
        known: 1,
        summed_mask: 0b11 << shift,
        summed_shift: shift,
        _pad: 0,
        summed: byte(summed)?,
        csum_start: byte(start)?,
        head: byte(head)?,
        data: byte(data)?,
    })
}

#[cfg(test)]
#[path = "skb_tests.rs"]
mod tests;
