//! Google Cloud Storage's protocol as generated: a write stream's redirect
//! and an error's reason come back out of a status as the store sends them.

use prost::Message;
use virtax_bucket::google::rpc::{ErrorInfo, Status};
use virtax_bucket::google::storage::v2::BidiWriteObjectRedirectedError;

const REDIRECT: &str = "type.googleapis.com/google.storage.v2.BidiWriteObjectRedirectedError";
const ERROR_INFO: &str = "type.googleapis.com/google.rpc.ErrorInfo";

fn any(type_url: &str, value: Vec<u8>) -> prost_types::Any {
    prost_types::Any {
        type_url: type_url.to_owned(),
        value,
    }
}

#[test]
fn a_write_streams_redirect_is_read_out_of_its_status() {
    let redirect = BidiWriteObjectRedirectedError {
        routing_token: Some(String::from("a-routing-token")),
        write_handle: None,
        generation: Some(1_797_776_821_713_707),
    };
    let sent = Status {
        code: tonic::Code::Aborted as i32,
        message: String::from("redirected"),
        details: vec![any(REDIRECT, redirect.encode_to_vec())],
    };
    let status = tonic::Status::with_details(
        tonic::Code::Aborted,
        "redirected",
        sent.encode_to_vec().into(),
    );
    let came = Status::decode(status.details()).expect("a google.rpc.Status");
    let found = came
        .details
        .iter()
        .find(|detail| detail.type_url == REDIRECT)
        .map(|detail| BidiWriteObjectRedirectedError::decode(detail.value.as_slice()))
        .expect("a redirect among the details")
        .expect("the redirect decodes");
    assert_eq!(found, redirect);
}

#[test]
fn an_errors_reason_is_read_out_of_its_status() {
    let info = ErrorInfo {
        reason: String::from("GRPC_APPENDABLE_OBJECT_NOT_EXCLUSIVE_WRITER"),
        domain: String::from("storage.googleapis.com"),
        metadata: std::collections::HashMap::new(),
    };
    let sent = Status {
        code: tonic::Code::FailedPrecondition as i32,
        message: String::from("A different writer has become the exclusive writer of this object."),
        details: vec![any(ERROR_INFO, info.encode_to_vec())],
    };
    let status = tonic::Status::with_details(
        tonic::Code::FailedPrecondition,
        sent.message.clone(),
        sent.encode_to_vec().into(),
    );
    assert_eq!(status.code(), tonic::Code::FailedPrecondition);
    let came = Status::decode(status.details()).expect("a google.rpc.Status");
    let reason = came
        .details
        .iter()
        .filter(|detail| detail.type_url == ERROR_INFO)
        .find_map(|detail| ErrorInfo::decode(detail.value.as_slice()).ok())
        .map(|info| info.reason);
    assert_eq!(
        reason.as_deref(),
        Some("GRPC_APPENDABLE_OBJECT_NOT_EXCLUSIVE_WRITER")
    );
}

#[test]
fn an_append_on_a_generation_at_an_offset_is_one_message() {
    use virtax_bucket::google::storage::v2::{
        AppendObjectSpec, BidiWriteObjectRequest, ChecksummedData, bidi_write_object_request,
    };
    let sent = BidiWriteObjectRequest {
        write_offset: 12_288,
        first_message: Some(bidi_write_object_request::FirstMessage::AppendObjectSpec(
            AppendObjectSpec {
                bucket: String::from("projects/_/buckets/a-bucket"),
                object: String::from("pool/00000000/00"),
                generation: 1_797_776_821_713_707,
                routing_token: Some(String::from("a-routing-token")),
                ..AppendObjectSpec::default()
            },
        )),
        data: Some(bidi_write_object_request::Data::ChecksummedData(
            ChecksummedData {
                content: vec![7; 4096],
                crc32c: Some(crc32c::crc32c(&[7; 4096])),
            },
        )),
        flush: true,
        state_lookup: true,
        ..BidiWriteObjectRequest::default()
    };
    let came = BidiWriteObjectRequest::decode(sent.encode_to_vec().as_slice()).expect("it decodes");
    assert_eq!(came, sent);
}

#[tokio::test]
async fn the_storage_client_is_made_on_a_channel() {
    use virtax_bucket::google::storage::v2::storage_client::StorageClient;
    let channel = tonic::transport::Endpoint::from_static("http://127.0.0.1:9").connect_lazy();
    let _client: StorageClient<tonic::transport::Channel> = StorageClient::new(channel);
}
