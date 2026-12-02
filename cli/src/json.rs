use serde_json::Value;
use virtax_client::shape;

/// An answer in the form `--json` prints it, shaped only when it is printed: reading the API's
/// descriptors costs more than the call itself, and a view does not need them.
pub enum Json {
    Encoded { bytes: Vec<u8>, name: String },
    Shaped(Value),
    Later(Box<dyn FnOnce() -> Value>),
}

impl Json {
    pub fn value(self) -> Value {
        match self {
            Self::Encoded { bytes, name } => shape::answer_bytes(&bytes, &name),
            Self::Shaped(value) => value,
            Self::Later(make) => make(),
        }
    }

    pub fn later(make: impl FnOnce() -> Value + 'static) -> Self {
        Self::Later(Box::new(make))
    }
}

impl From<Value> for Json {
    fn from(value: Value) -> Self {
        Self::Shaped(value)
    }
}

pub fn of<M: prost::Message>(message: &M, name: &str) -> Json {
    Json::Encoded {
        bytes: message.encode_to_vec(),
        name: name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::failure::{Class, Failure};

    #[derive(Clone, PartialEq, prost::Message)]
    struct Stamp {
        #[prost(int64, tag = "1")]
        seconds: i64,
        #[prost(int32, tag = "2")]
        nanos: i32,
    }

    #[test]
    fn a_time_is_rfc_3339() {
        let at = Stamp {
            seconds: 1_796_000_592,
            nanos: 0,
        };
        assert_eq!(
            of(&at, "google.protobuf.Timestamp").value(),
            Value::String("2026-11-30T01:03:12Z".into())
        );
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
