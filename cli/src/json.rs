use std::sync::LazyLock;

use prost_reflect::{DescriptorPool, DynamicMessage, SerializeOptions};
use serde_json::Value;

use crate::failure::{Class, Failure};

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the command groups being written call of")
)]
static POOL: LazyLock<Option<DescriptorPool>> = LazyLock::new(|| {
    DescriptorPool::decode(include_bytes!(concat!(env!("OUT_DIR"), "/api.bin")).as_slice()).ok()
});

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the command groups being written call it")
)]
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

    #[test]
    fn a_failure_keeps_its_class_reason_and_fields() {
        let status = tonic::Status::with_details(
            tonic::Code::FailedPrecondition,
            "the disk is in use",
            br#"{"failure":"conflict","reason":"the disk is in use","by":"m-1","blocks":["boot"]}"#
                .to_vec()
                .into(),
        );
        let failure = Failure::from(status);
        assert_eq!(failure.class, Class::Conflict);
        assert_eq!(
            failure.json(),
            serde_json::json!({"failure": "conflict", "reason": "the disk is in use", "by": "m-1", "blocks": ["boot"]})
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
