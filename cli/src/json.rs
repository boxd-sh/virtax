use std::sync::LazyLock;

use prost_reflect::{DescriptorPool, DynamicMessage, SerializeOptions};
use serde_json::Value;

use crate::failure::{Class, Failure};

static POOL: LazyLock<Option<DescriptorPool>> = LazyLock::new(|| {
    DescriptorPool::decode(include_bytes!(concat!(env!("OUT_DIR"), "/api.bin")).as_slice()).ok()
});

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
    let options = SerializeOptions::new()
        .skip_default_fields(false)
        .stringify_64_bit_integers(false);
    dynamic
        .serialize_with_options(serde_json::value::Serializer, &options)
        .unwrap_or(Value::Null)
}

#[derive(Clone, PartialEq, prost::Message)]
struct Any {
    #[prost(string, tag = "1")]
    type_url: String,
    #[prost(bytes = "vec", tag = "2")]
    value: Vec<u8>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct RpcStatus {
    #[prost(int32, tag = "1")]
    code: i32,
    #[prost(string, tag = "2")]
    message: String,
    #[prost(message, repeated, tag = "3")]
    details: Vec<Any>,
}

fn fields(detail: &Any) -> Option<serde_json::Map<String, Value>> {
    let name = detail.type_url.rsplit('/').next()?;
    let descriptor = POOL.as_ref()?.get_message_by_name(name)?;
    let dynamic = DynamicMessage::decode(descriptor, detail.value.as_slice()).ok()?;
    let options = SerializeOptions::new().skip_default_fields(true);
    match dynamic.serialize_with_options(serde_json::value::Serializer, &options) {
        Ok(Value::Object(fields)) => Some(fields),
        _ => None,
    }
}

pub fn failure(status: &tonic::Status) -> Failure {
    let mut failure = Failure::new(Class::of_code(status.code()), status.message());
    let Ok(decoded) = <RpcStatus as prost::Message>::decode(status.details()) else {
        return failure;
    };
    for (name, value) in decoded.details.iter().filter_map(fields).flatten() {
        if name != "failure" && name != "reason" {
            failure.details.push((name, value));
        }
    }
    failure
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, PartialEq, prost::Message)]
    struct Stamp {
        #[prost(int64, tag = "1")]
        seconds: i64,
        #[prost(int32, tag = "2")]
        nanos: i32,
    }

    #[test]
    fn a_message_is_its_canonical_json() {
        let at = Stamp {
            seconds: 1_796_000_592,
            nanos: 0,
        };
        assert_eq!(
            of(&at, "google.protobuf.Timestamp"),
            Value::String("2026-11-30T01:03:12Z".into())
        );
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct NoSuchDisk {
        #[prost(string, tag = "1")]
        disk: String,
    }

    #[test]
    fn a_failure_keeps_its_class_reason_and_fields() {
        let detail = NoSuchDisk { disk: "d-1".into() };
        let details = prost::Message::encode_to_vec(&RpcStatus {
            code: tonic::Code::NotFound as i32,
            message: "no such disk".into(),
            details: vec![Any {
                type_url: "type.googleapis.com/virtax.machine.NoSuchDisk".into(),
                value: prost::Message::encode_to_vec(&detail),
            }],
        });
        let status =
            tonic::Status::with_details(tonic::Code::NotFound, "no such disk", details.into());
        let failure = Failure::from(status);
        assert_eq!(failure.class, Class::Missing);
        assert_eq!(
            failure.json(),
            serde_json::json!({"failure": "missing", "reason": "no such disk", "disk": "d-1"})
        );
    }

    #[test]
    fn a_failure_without_details_is_its_reason() {
        let failure = Failure::from(tonic::Status::not_found("there is no such machine"));
        assert_eq!(failure.class, Class::Missing);
        assert!(failure.details.is_empty());
        assert_eq!(failure.reason, "there is no such machine");
    }
}
