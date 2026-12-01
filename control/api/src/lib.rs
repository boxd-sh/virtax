macro_rules! services {
    ($($module:ident => $package:literal),* $(,)?) => {$(
        pub mod $module {
            tonic::include_proto!($package);
        }
    )*};
}

services! {
    cluster => "virtax.control.cluster",
    network => "virtax.control.network",
    machine => "virtax.control.machine",
    point => "virtax.control.point",
    range => "virtax.control.range",
    port => "virtax.control.port",
    gateway => "virtax.control.gateway",
    host => "virtax.control.host",
    zone => "virtax.control.zone",
    issuer => "virtax.control.issuer",
    certificate => "virtax.control.certificate",
    secret => "virtax.control.secret",
    access => "virtax.control.access",
    host_service => "virtax.control.host_service",
    guest_service => "virtax.control.guest_service",
    inside => "virtax.control.inside",
    fs => "virtax.control.fs",
}

#[expect(
    clippy::wrong_self_convention,
    reason = "the operations fromImage and fromUrl are the spec's names"
)]
pub mod disk {
    tonic::include_proto!("virtax.control.disk");
}

pub const PORT: u16 = 7400;

pub mod proof {
    use tonic::metadata::{Ascii, MetadataMap, MetadataValue};

    pub const METADATA: &str = "authorization";
    const SCHEME: &str = "Bearer ";

    #[derive(Debug, thiserror::Error)]
    #[error("a proof cannot travel in metadata")]
    pub struct Unsendable;

    #[derive(Clone, Debug)]
    pub struct Proof(MetadataValue<Ascii>);

    impl Proof {
        pub fn new(token_or_secret: &str) -> Result<Self, Unsendable> {
            format!("{SCHEME}{token_or_secret}")
                .parse()
                .map(Self)
                .map_err(|_| Unsendable)
        }

        pub fn carry(&self, metadata: &mut MetadataMap) {
            metadata.insert(METADATA, self.0.clone());
        }
    }

    impl tonic::service::Interceptor for Proof {
        fn call(
            &mut self,
            mut request: tonic::Request<()>,
        ) -> Result<tonic::Request<()>, tonic::Status> {
            self.carry(request.metadata_mut());
            Ok(request)
        }
    }

    pub fn carried(metadata: &MetadataMap) -> Option<&str> {
        metadata
            .get(METADATA)?
            .to_str()
            .ok()?
            .strip_prefix(SCHEME)
            .filter(|proof| !proof.is_empty())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_carried_proof_is_read_back() {
            let mut metadata = MetadataMap::new();
            Proof::new("secret").unwrap().carry(&mut metadata);
            assert_eq!(carried(&metadata), Some("secret"));
        }

        #[test]
        fn nothing_but_a_bearer_proof_counts() {
            let mut metadata = MetadataMap::new();
            assert_eq!(carried(&metadata), None);
            metadata.insert(METADATA, "Basic secret".parse().unwrap());
            assert_eq!(carried(&metadata), None);
        }
    }
}
