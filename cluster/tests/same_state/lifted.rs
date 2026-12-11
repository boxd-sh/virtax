//! A generated change as a newer build sends it.

use prost::Message;
use prost_reflect::ReflectMessage;
use virtax_cluster::proto;

/// `change` as a build of the rules after `below` sends it: every Applies
/// in it, at any depth, that goes up to `below` goes up to the rules after,
/// so that a node that can follow the cluster at `below` can follow it
/// there too.
pub fn lifted(
    pool: &prost_reflect::DescriptorPool,
    change: &proto::Change,
    below: u32,
) -> proto::Change {
    fn lift(message: &mut prost_reflect::DynamicMessage, below: u32) {
        if message.descriptor().full_name() == "virtax.cluster.Applies" {
            if message.get_field_by_name("to").and_then(|to| to.as_u32()) == Some(below) {
                message.set_field_by_name("to", prost_reflect::Value::U32(below + 1));
            }
            return;
        }
        let fields: Vec<_> = message.descriptor().fields().collect();
        for field in fields {
            if !message.has_field(&field) {
                continue;
            }
            match message.get_field_mut(&field) {
                prost_reflect::Value::Message(inner) => lift(inner, below),
                prost_reflect::Value::List(items) => {
                    for item in items {
                        if let prost_reflect::Value::Message(inner) = item {
                            lift(inner, below);
                        }
                    }
                }
                prost_reflect::Value::Map(entries) => {
                    for value in entries.values_mut() {
                        if let prost_reflect::Value::Message(inner) = value {
                            lift(inner, below);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let descriptor = pool
        .get_message_by_name("virtax.cluster.Change")
        .expect("the change");
    let mut message =
        prost_reflect::DynamicMessage::decode(descriptor, change.encode_to_vec().as_slice())
            .expect("a change reads");
    lift(&mut message, below);
    proto::Change::decode(message.encode_to_vec().as_slice()).expect("a change reads back")
}
