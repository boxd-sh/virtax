use std::fmt;
use std::str::FromStr;

use tonic::metadata::AsciiMetadataValue;
use tonic::service::Interceptor;
use tonic::{Request, Status};

#[derive(Clone)]
pub struct Proof(AsciiMetadataValue);

#[derive(Debug, thiserror::Error)]
#[error("a session token or an API key secret is one or more visible ASCII characters")]
pub struct InvalidProof;

impl FromStr for Proof {
    type Err = InvalidProof;

    fn from_str(secret: &str) -> Result<Self, Self::Err> {
        let visible = !secret.is_empty() && secret.bytes().all(|b| b.is_ascii_graphic());
        let mut bearer: AsciiMetadataValue = visible
            .then(|| format!("Bearer {secret}"))
            .ok_or(InvalidProof)?
            .parse()
            .map_err(|_| InvalidProof)?;
        bearer.set_sensitive(true);
        Ok(Self(bearer))
    }
}

impl fmt::Debug for Proof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Proof").finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct Carry(Option<Proof>);

impl Carry {
    pub(crate) fn new(proof: Option<Proof>) -> Self {
        Self(proof)
    }
}

impl Interceptor for Carry {
    fn call(&mut self, mut request: Request<()>) -> Result<Request<()>, Status> {
        if let Some(Proof(bearer)) = &self.0 {
            request
                .metadata_mut()
                .insert(crate::api::proof::METADATA, bearer.clone());
        }
        Ok(request)
    }
}
