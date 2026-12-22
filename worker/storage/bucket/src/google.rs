//! Google Cloud Storage's own protocol (google.storage.v2), generated from
//! googleapis' protos as they are, pinned in proto/googleapis/SOURCE: the
//! client of the Storage service alone, with the messages its answers and
//! their error details carry.

#![allow(
    clippy::all,
    clippy::pedantic,
    clippy::nursery,
    missing_docs,
    unreachable_pub,
    rustdoc::all
)]

pub mod api {
    tonic::include_proto!("google.api");
}

pub mod iam {
    pub mod v1 {
        tonic::include_proto!("google.iam.v1");
    }
}

pub mod rpc {
    tonic::include_proto!("google.rpc");
}

pub mod storage {
    pub mod v2 {
        tonic::include_proto!("google.storage.v2");
    }
}

pub mod r#type {
    tonic::include_proto!("google.r#type");
}
