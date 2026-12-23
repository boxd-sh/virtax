//! A failure's details as google.rpc.Status carries them, for Windows, where the guest's program crate, which has them
//! on Unix, is not built. Its test on Unix holds it to the guest's: the same bytes, each read by the other.

pub fn failure(
    code: tonic::Code,
    reason: impl std::fmt::Display,
    name: &str,
    detail: &impl prost::Message,
) -> tonic::Status {
    let message = reason.to_string();
    let details = prost::Message::encode_to_vec(&RpcStatus {
        code: code as i32,
        message: message.clone(),
        details: vec![Any {
            type_url: format!("type.googleapis.com/{name}"),
            value: detail.encode_to_vec(),
        }],
    });
    tonic::Status::with_details(code, message, details.into())
}

pub fn failure_detail<T: prost::Message + Default>(
    status: &tonic::Status,
    name: &str,
) -> Option<T> {
    let decoded = <RpcStatus as prost::Message>::decode(status.details()).ok()?;
    let wanted = format!("type.googleapis.com/{name}");
    decoded
        .details
        .into_iter()
        .find(|detail| detail.type_url == wanted)
        .and_then(|detail| T::decode(detail.value.as_slice()).ok())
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

#[cfg(all(test, unix))]
mod the_guest_s {
    #[derive(Clone, PartialEq, prost::Message)]
    struct MachineNotFound {
        #[prost(string, tag = "1")]
        machine: String,
    }

    #[test]
    fn details_are_written_and_read_as_the_guest_s_program_does() {
        let name = "virtax.test.MachineNotFound";
        let detail = MachineNotFound {
            machine: "m-1".into(),
        };
        let here = super::failure(tonic::Code::NotFound, "no machine m-1", name, &detail);
        let guest =
            virtax_guest_program::failure(tonic::Code::NotFound, "no machine m-1", name, &detail);
        assert_eq!(here.details(), guest.details());
        assert_eq!(here.message(), guest.message());
        assert_eq!(
            super::failure_detail::<MachineNotFound>(&guest, name),
            Some(detail.clone())
        );
        assert_eq!(
            virtax_guest_program::failure_detail::<MachineNotFound>(&here, name),
            Some(detail)
        );
        assert_eq!(
            super::failure_detail::<MachineNotFound>(&here, "virtax.other"),
            None
        );
    }
}
