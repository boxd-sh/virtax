pub mod proto {
    tonic::include_proto!("virtax.vmm");
}

pub mod fitting;
pub mod orders;
pub mod vm;

pub use proto::*;
