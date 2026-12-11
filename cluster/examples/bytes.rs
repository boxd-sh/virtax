//! Bytes both ways, for the end gate: one source for every commit, reaching
//! the state only through the same_state adapter of the tree it is built
//! in (`hold_whole` takes bytes in as a node does, `whole` gives the bytes
//! its keep writes, which are also those of a whole copy it sends).
//!
//!   rich SEED RULES MAPS OUT   the last state of SEED's log at RULES, every
//!                              list and map of the state with at least two
//!                              rows and every singular message set; MAPS
//!                              is how many entries a map gets (1: raw bytes
//!                              are then comparable; 2: as the gate asks)
//!   again IN OUT               IN taken in and written again
//!   run IN SEED STEPS OUT LINES IN taken in, the first STEPS changes of
//!                              SEED's log applied, the state written to OUT
//!                              and one line per outcome to LINES
//!   canon IN OUT               IN in the canonical form (maps by key)
//!   rows IN                    rows of every list and map of IN, by field

#![allow(deprecated, reason = "a tool that reads and writes agreed states whole")]
#![allow(dead_code, reason = "the harness's modules, of which this uses a part")]

#[path = "../tests/same_state/adapter.rs"]
mod adapter;
#[path = "../tests/same_state/canonical.rs"]
mod canonical;
#[path = "../tests/same_state/generator.rs"]
mod generator;

use prost_reflect::{DynamicMessage, Kind, MapKey, MessageDescriptor, ReflectMessage, Value};
use sha2::{Digest, Sha256};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
use virtax_cluster::apply::Outcome;
use virtax_cluster::proto;
use virtax_machine::proto as model;

fn kept(held: &adapter::Held) -> Vec<u8> {
    prost::Message::encode_to_vec(&adapter::whole(held))
}

fn scalar(kind: &Kind, tag: &str, at: usize) -> Option<Value> {
    Some(match kind {
        Kind::String => Value::String(format!("{tag}-{at}")),
        Kind::Bytes => Value::Bytes(format!("{tag}-{at}").into_bytes().into()),
        Kind::Bool => Value::Bool(true),
        Kind::Uint32 | Kind::Fixed32 => Value::U32(at as u32 + 1),
        Kind::Uint64 | Kind::Fixed64 => Value::U64(at as u64 + 1),
        Kind::Int32 | Kind::Sint32 | Kind::Sfixed32 => Value::I32(at as i32 + 1),
        Kind::Int64 | Kind::Sint64 | Kind::Sfixed64 => Value::I64(at as i64 + 1),
        Kind::Float => Value::F32(at as f32 + 1.5),
        Kind::Double => Value::F64(at as f64 + 1.5),
        Kind::Enum(e) => Value::EnumNumber(
            e.values().map(|v| v.number()).find(|n| *n != 0).unwrap_or(0),
        ),
        Kind::Message(_) => return None,
    })
}

fn key(kind: &Kind, tag: &str, at: usize) -> MapKey {
    match scalar(kind, tag, at).expect("a map key is scalar") {
        Value::String(s) => MapKey::String(s),
        Value::Bool(b) => MapKey::Bool(b ^ (at % 2 == 1)),
        Value::U32(v) => MapKey::U32(v),
        Value::U64(v) => MapKey::U64(v),
        Value::I32(v) => MapKey::I32(v),
        Value::I64(v) => MapKey::I64(v),
        other => panic!("no map key {other:?}"),
    }
}

/// A message with every field set, values told apart by `at`.
fn filled(descriptor: &MessageDescriptor, tag: &str, at: usize, maps: usize, depth: usize) -> DynamicMessage {
    let mut message = DynamicMessage::new(descriptor.clone());
    if depth > 4 {
        return message;
    }
    let mut oneofs = std::collections::BTreeSet::new();
    for field in descriptor.fields() {
        if let Some(oneof) = field.containing_oneof() {
            if !field.is_proto3_optional_kind() && !oneofs.insert(oneof.name().to_owned()) {
                continue;
            }
        }
        let tag = format!("{tag}.{}", field.name());
        if field.is_map() {
            let Kind::Message(entry) = field.kind() else { unreachable!() };
            let k = entry.map_entry_key_field().kind();
            let v = entry.map_entry_value_field();
            let map = (0..maps)
                .map(|i| (key(&k, &tag, at * 10 + i), one(&v.kind(), &tag, at * 10 + i, maps, depth)))
                .collect();
            message.set_field(&field, Value::Map(map));
        } else if field.is_list() {
            let list = (0..2).map(|i| one(&field.kind(), &tag, at * 10 + i, maps, depth)).collect();
            message.set_field(&field, Value::List(list));
        } else {
            message.set_field(&field, one(&field.kind(), &tag, at, maps, depth));
        }
    }
    message
}

trait Optional {
    fn is_proto3_optional_kind(&self) -> bool;
}
impl Optional for prost_reflect::FieldDescriptor {
    fn is_proto3_optional_kind(&self) -> bool {
        self.field_descriptor_proto().proto3_optional()
    }
}

fn one(kind: &Kind, tag: &str, at: usize, maps: usize, depth: usize) -> Value {
    match kind {
        Kind::Message(m) => Value::Message(filled(m, tag, at, maps, depth + 1)),
        other => scalar(other, tag, at).expect("scalar"),
    }
}

/// Every map in `message`, at every depth, cut to at most `maps` entries.
fn cut(message: &mut DynamicMessage, maps: usize) {
    let descriptor = message.descriptor();
    for field in descriptor.fields() {
        if !message.has_field(&field) {
            continue;
        }
        let value = message.get_field_mut(&field);
        match value {
            Value::Map(map) => {
                let keep: Vec<MapKey> = {
                    let mut keys: Vec<MapKey> = map.keys().cloned().collect();
                    keys.sort();
                    keys.into_iter().take(maps).collect()
                };
                map.retain(|k, _| keep.contains(k));
                for v in map.values_mut() {
                    if let Value::Message(m) = v {
                        cut(m, maps);
                    }
                }
            }
            Value::List(list) => {
                for v in list.iter_mut() {
                    if let Value::Message(m) = v {
                        cut(m, maps);
                    }
                }
            }
            Value::Message(m) => cut(m, maps),
            _ => {}
        }
    }
}

fn pool() -> prost_reflect::DescriptorPool {
    canonical::descriptors()
}

fn state_descriptor(pool: &prost_reflect::DescriptorPool) -> MessageDescriptor {
    pool.get_message_by_name("virtax.cluster.State").expect("the state")
}

fn rows(whole: &[u8]) -> Vec<(String, String)> {
    let pool = pool();
    let d = state_descriptor(&pool);
    let m = DynamicMessage::decode(d.clone(), whole).expect("the state reads");
    d.fields()
        .map(|f| {
            let n = match m.get_field(&f).as_ref() {
                Value::List(l) => l.len().to_string(),
                Value::Map(e) => e.len().to_string(),
                _ => String::from(if m.has_field(&f) { "v" } else { "-" }),
            };
            (f.name().to_owned(), n)
        })
        .collect()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).unwrap_or_else(|| panic!("argument {i}")).clone();
    match arg(0).as_str() {
        "rich" => {
            let (seed, rules, maps): (u64, u32, usize) =
                (arg(1).parse().unwrap(), arg(2).parse().unwrap(), arg(3).parse().unwrap());
            let mut held = adapter::hold_whole(&generator::start(rules, seed));
            for change in generator::generated(seed, 1_500) {
                adapter::apply(&mut held, change);
            }
            let pool = pool();
            let d = state_descriptor(&pool);
            let mut state = DynamicMessage::decode(d.clone(), kept(&held).as_slice()).unwrap();
            for field in d.fields() {
                let tag = format!("gate.{}", field.name());
                if field.is_map() {
                    let Kind::Message(entry) = field.kind() else { unreachable!() };
                    let k = entry.map_entry_key_field().kind();
                    let v = entry.map_entry_value_field().kind();
                    let Value::Map(map) = state.get_field_mut(&field) else { unreachable!() };
                    let mut i = 0;
                    while map.len() < 2 {
                        map.insert(key(&k, &tag, 900 + i), one(&v, &tag, 900 + i, maps, 0));
                        i += 1;
                    }
                } else if field.is_list() {
                    let kind = field.kind();
                    let Value::List(list) = state.get_field_mut(&field) else { unreachable!() };
                    let mut i = 0;
                    while list.len() < 2 {
                        list.push(one(&kind, &tag, 900 + i, maps, 0));
                        i += 1;
                    }
                } else if let Kind::Message(m) = field.kind() {
                    if !state.has_field(&field) {
                        state.set_field(&field, Value::Message(filled(&m, &tag, 900, maps, 1)));
                    }
                }
            }
            cut(&mut state, maps);
            let bytes = prost::Message::encode_to_vec(&state);
            // Through the node's own taking in, so that the file is a state a node holds.
            let held = adapter::hold_whole(&bytes);
            std::fs::write(arg(4), kept(&held)).unwrap();
        }
        "again" => {
            let held = adapter::hold_whole(&std::fs::read(arg(1)).unwrap());
            std::fs::write(arg(2), kept(&held)).unwrap();
        }
        "run" => {
            let mut held = adapter::hold_whole(&std::fs::read(arg(1)).unwrap());
            let (seed, steps): (u64, usize) = (arg(2).parse().unwrap(), arg(3).parse().unwrap());
            let shape = canonical::Shape::of(&pool());
            let mut lines = String::new();
            for (at, change) in generator::generated(seed, 1_500).into_iter().take(steps).enumerate() {
                let line = match adapter::apply(&mut held, change) {
                    Outcome::Done(a) => format!(
                        "{at} done {} {}",
                        a.type_name,
                        hex(&Sha256::digest(canonical::canonical_message(&shape, &a.type_name, &a.bytes)))
                    ),
                    Outcome::Refused(r) => format!(
                        "{at} refused {} {} {}",
                        r.reason,
                        r.detail_type,
                        hex(&Sha256::digest(canonical::canonical_message(&shape, &r.detail_type, &r.detail)))
                    ),
                };
                lines.push_str(&line);
                lines.push('\n');
            }
            std::fs::write(arg(4), kept(&held)).unwrap();
            std::fs::write(arg(5), lines).unwrap();
        }
        "canon" => {
            let shape = canonical::Shape::of(&pool());
            let held = adapter::hold_whole(&std::fs::read(arg(1)).unwrap());
            std::fs::write(arg(2), canonical::canonical(&shape, &adapter::whole(&held))).unwrap();
        }
        "rows" => {
            for (name, n) in rows(&std::fs::read(arg(1)).unwrap()) {
                println!("{name} {n}");
            }
        }
        other => panic!("no command {other}"),
    }
    let _ = (std::any::type_name::<proto::State>(), std::any::type_name::<model::Size>());
}
