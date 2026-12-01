use std::sync::LazyLock;

use prost_reflect::{DescriptorPool, DynamicMessage, SerializeOptions};
use serde_json::Value;

use crate::failure::{Class, Failure};

#[expect(dead_code, reason = "the command groups being written call of")]
static POOL: LazyLock<Option<DescriptorPool>> = LazyLock::new(|| {
    DescriptorPool::decode(include_bytes!(concat!(env!("OUT_DIR"), "/api.bin")).as_slice()).ok()
});

#[expect(dead_code, reason = "the command groups being written call it")]
pub fn of<M: prost::Message>(message: &M, name: &str) -> Value {
    let Some(descriptor) = POOL
        .as_ref()
        .and_then(|pool| pool.get_message_by_name(name))
    else {
        return Value::Null;
    };
    let Ok(dynamic) = DynamicMessage::decode(descriptor, message.encode_to_vec().as_slice()) else {
        return Value::Null;
    };
    let options = SerializeOptions::new().skip_default_fields(true);
    dynamic
        .serialize_with_options(serde_json::value::Serializer, &options)
        .unwrap_or(Value::Null)
}

pub fn failure(status: &tonic::Status) -> Failure {
    let mut failure = Failure::new(Class::of_code(status.code()), status.message());
    if let Ok(Value::Object(fields)) = serde_json::from_slice::<Value>(status.details()) {
        for (name, value) in fields {
            if name != "failure" && name != "reason" {
                failure.details.push((name, value));
            }
        }
    }
    failure
}
