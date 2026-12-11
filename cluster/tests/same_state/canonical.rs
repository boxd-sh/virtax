//! A state written out in one fixed way: its own encoding, with the entries
//! of every map, at any depth, put in one order. Two states that are the same
//! give the same bytes, and the same bytes are the same state; the state's
//! own encoding cannot say that, since a map encodes in no set order.

#![allow(
    dead_code,
    reason = "each test or tool that includes this module uses a part of it"
)]

use prost::Message;
use prost_reflect::DescriptorPool;

/// Every message the cluster's protocol has, read from its own files.
pub fn descriptors() -> DescriptorPool {
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let files = protox::compile(
        [
            "virtax/cluster/cluster.proto",
            "virtax/cluster/ingress.proto",
            "virtax/cluster/services.proto",
            "virtax/cluster/hosted.proto",
            "virtax/cluster/access.proto",
            "virtax/cluster/storage.proto",
            "virtax/cluster/replica.proto",
            "virtax/cluster/nodes.proto",
            "virtax/cluster/changes.proto",
        ],
        [here.join("proto"), here.join("../machine/proto")],
    )
    .expect("the protocol compiles");
    DescriptorPool::from_file_descriptor_set(files).expect("the protocol's descriptors")
}

/// What a field of a message is, for writing the message out: a map, whose
/// entries are put in order, a message to write out the same way, or
/// anything else, kept as it is encoded.
#[derive(Clone)]
enum Field {
    Map(Option<String>),
    Message(String),
    List(String),
    Sorted(String),
    Other,
}

/// The fields of every message the state is made of, by name and number.
#[derive(Clone)]
pub struct Shape(std::collections::HashMap<String, std::collections::HashMap<u32, Field>>);

impl Shape {
    /// This shape, with the state's own lists read as maps: their entries
    /// put in one order.
    pub fn unordered(&self) -> Self {
        let mut shape = self.clone();
        if let Some(fields) = shape.0.get_mut("virtax.cluster.State") {
            for field in fields.values_mut() {
                if let Field::List(of) = field {
                    *field = Field::Sorted(of.clone());
                }
            }
        }
        shape
    }

    /// The fields of every message in `pool`.
    pub fn of(pool: &DescriptorPool) -> Self {
        let mut shape = std::collections::HashMap::new();
        for message in pool.all_messages() {
            let mut fields = std::collections::HashMap::new();
            for field in message.fields() {
                let kind = match field.kind() {
                    prost_reflect::Kind::Message(inner) if field.is_map() => {
                        let value = inner.map_entry_value_field();
                        Field::Map(match value.kind() {
                            prost_reflect::Kind::Message(of) => Some(of.full_name().to_owned()),
                            _ => None,
                        })
                    }
                    prost_reflect::Kind::Message(inner) if field.is_list() => {
                        Field::List(inner.full_name().to_owned())
                    }
                    prost_reflect::Kind::Message(inner) => {
                        Field::Message(inner.full_name().to_owned())
                    }
                    _ => Field::Other,
                };
                fields.insert(field.number(), kind);
            }
            shape.insert(message.full_name().to_owned(), fields);
        }
        Self(shape)
    }
}

/// The message named `name`, encoded as `bytes`, written out the one way;
/// bytes of a message the protocol does not have, as they are.
pub fn canonical_message(shape: &Shape, name: &str, bytes: &[u8]) -> Vec<u8> {
    if !shape.0.contains_key(name) {
        return bytes.to_vec();
    }
    let mut out = Vec::new();
    written(shape, name, bytes, &mut out);
    out
}

/// `state` written out in the one fixed way: its own encoding, in which only
/// the entries of each map, at any depth, are put in one order.
pub fn canonical(shape: &Shape, state: &impl Message) -> Vec<u8> {
    let mut out = Vec::new();
    written(
        shape,
        "virtax.cluster.State",
        &state.encode_to_vec(),
        &mut out,
    );
    out
}

/// `state` written out as [`canonical`] does with `unordered`, a shape from
/// [`Shape::unordered`]: each of the state's own lists (not the lists inside
/// its records) is put in one order too, so two states that hold the same
/// things in other orders give the same bytes.
pub fn canonical_unordered(unordered: &Shape, state: &impl Message) -> Vec<u8> {
    canonical(unordered, state)
}

fn varint(bytes: &[u8], at: &mut usize) -> u64 {
    let mut value = 0u64;
    let mut shift = 0;
    loop {
        let byte = bytes[*at];
        *at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return value;
        }
        shift += 7;
    }
}

fn put_varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// The messages that carry another message as bytes beside its name, each
/// by the numbers of the name's field and of the bytes': the answer or the
/// refusal of each report of a ReportedMany.
const NAMED_BYTES: [(&str, u64, u64); 2] = [
    ("virtax.cluster.ReportOutcomes.Answered", 1, 2),
    ("virtax.cluster.ReportOutcomes.Refused", 3, 4),
];

/// A message that carries another as bytes beside its name, with those
/// bytes written out the one way as the message they name: an inner answer
/// with a map in it is encoded in no set order, and only its name says what
/// it is.
fn named_bytes(shape: &Shape, bytes: &[u8], name_field: u64, bytes_field: u64) -> Vec<u8> {
    let mut name = String::new();
    let mut at = 0;
    while at < bytes.len() {
        let tag = varint(bytes, &mut at);
        match tag & 7 {
            0 => {
                varint(bytes, &mut at);
            }
            1 => at += 8,
            5 => at += 4,
            _ => {
                let length = varint(bytes, &mut at) as usize;
                if tag >> 3 == name_field {
                    name = String::from_utf8_lossy(&bytes[at..at + length]).into_owned();
                }
                at += length;
            }
        }
    }
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let begun = at;
        let tag = varint(bytes, &mut at);
        match tag & 7 {
            0 => {
                varint(bytes, &mut at);
                out.extend_from_slice(&bytes[begun..at]);
            }
            1 => {
                at += 8;
                out.extend_from_slice(&bytes[begun..at]);
            }
            5 => {
                at += 4;
                out.extend_from_slice(&bytes[begun..at]);
            }
            _ => {
                let length = varint(bytes, &mut at) as usize;
                let inner = &bytes[at..at + length];
                at += length;
                match tag >> 3 == bytes_field {
                    true => {
                        let done = canonical_message(shape, &name, inner);
                        put_varint(tag, &mut out);
                        put_varint(done.len() as u64, &mut out);
                        out.extend_from_slice(&done);
                    }
                    false => out.extend_from_slice(&bytes[begun..at]),
                }
            }
        }
    }
    out
}

fn written(shape: &Shape, message: &str, bytes: &[u8], out: &mut Vec<u8>) {
    if let Some((_, name_field, bytes_field)) =
        NAMED_BYTES.iter().find(|(named, _, _)| *named == message)
    {
        out.extend_from_slice(&named_bytes(shape, bytes, *name_field, *bytes_field));
        return;
    }
    let fields = &shape.0[message];
    let mut at = 0;
    let mut entries: Vec<Vec<u8>> = Vec::new();
    let mut entries_of: Option<u64> = None;
    let flush = |entries: &mut Vec<Vec<u8>>, of: &mut Option<u64>, out: &mut Vec<u8>| {
        if let Some(tag) = of.take() {
            entries.sort();
            for entry in entries.drain(..) {
                put_varint(tag, out);
                put_varint(entry.len() as u64, out);
                out.extend_from_slice(&entry);
            }
        }
    };
    while at < bytes.len() {
        let tag = varint(bytes, &mut at);
        let number = (tag >> 3) as u32;
        let field = fields.get(&number).cloned().unwrap_or(Field::Other);
        if entries_of.is_some_and(|of| of != tag) {
            flush(&mut entries, &mut entries_of, out);
        }
        match tag & 7 {
            0 => {
                let begun = at;
                varint(bytes, &mut at);
                put_varint(tag, out);
                out.extend_from_slice(&bytes[begun..at]);
            }
            1 => {
                put_varint(tag, out);
                out.extend_from_slice(&bytes[at..at + 8]);
                at += 8;
            }
            5 => {
                put_varint(tag, out);
                out.extend_from_slice(&bytes[at..at + 4]);
                at += 4;
            }
            _ => {
                let length = varint(bytes, &mut at) as usize;
                let inner = &bytes[at..at + length];
                at += length;
                match field {
                    Field::Map(value) => {
                        entries_of = Some(tag);
                        entries.push(entry(shape, value.as_deref(), inner));
                    }
                    Field::Sorted(of) => {
                        let mut done = Vec::new();
                        written(shape, &of, inner, &mut done);
                        entries_of = Some(tag);
                        entries.push(done);
                    }
                    Field::Message(of) | Field::List(of) => {
                        let mut done = Vec::new();
                        written(shape, &of, inner, &mut done);
                        put_varint(tag, out);
                        put_varint(done.len() as u64, out);
                        out.extend_from_slice(&done);
                    }
                    Field::Other => {
                        put_varint(tag, out);
                        put_varint(length as u64, out);
                        out.extend_from_slice(inner);
                    }
                }
            }
        }
    }
    flush(&mut entries, &mut entries_of, out);
}

/// A map's entry with its value written out the one way, when it is a
/// message.
fn entry(shape: &Shape, value: Option<&str>, bytes: &[u8]) -> Vec<u8> {
    let Some(value) = value else {
        return bytes.to_vec();
    };
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let tag = varint(bytes, &mut at);
        match (tag >> 3, tag & 7) {
            (2, 2) => {
                let length = varint(bytes, &mut at) as usize;
                let mut done = Vec::new();
                written(shape, value, &bytes[at..at + length], &mut done);
                at += length;
                put_varint(tag, &mut out);
                put_varint(done.len() as u64, &mut out);
                out.extend_from_slice(&done);
            }
            (_, 0) => {
                let begun = at;
                varint(bytes, &mut at);
                put_varint(tag, &mut out);
                out.extend_from_slice(&bytes[begun..at]);
            }
            (_, 1) => {
                put_varint(tag, &mut out);
                out.extend_from_slice(&bytes[at..at + 8]);
                at += 8;
            }
            (_, 5) => {
                put_varint(tag, &mut out);
                out.extend_from_slice(&bytes[at..at + 4]);
                at += 4;
            }
            _ => {
                let length = varint(bytes, &mut at) as usize;
                put_varint(tag, &mut out);
                put_varint(length as u64, &mut out);
                out.extend_from_slice(&bytes[at..at + length]);
                at += length;
            }
        }
    }
    out
}
