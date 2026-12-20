//! Where a storage server's requests to a bucket get the key they are
//! signed with: the one place that decides it, so that a key kept elsewhere
//! later changes this file and nothing else.

use std::fmt;

use crate::sign::{Credentials, Provider, Secret};

/// A key of the store as the configuration has it, in clear (the owner's
/// ruling of 18 December 2026; see the spec's `secretsInTheFile`).
#[derive(Clone, PartialEq, Eq)]
pub struct BucketKey {
    pub id: String,
    pub secret: String,
}

/// Never the secret, in a log or an error.
impl fmt::Debug for BucketKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Key")
            .field("id", &self.id)
            .field("secret", &"(not shown)")
            .finish()
    }
}

/// The provider of a bucket whose configuration names `key`: that key, or
/// where it names none, the host's own credentials from the store, asked of
/// the metadata service at `metadata`.
#[must_use]
pub fn provider(key: Option<BucketKey>, metadata: std::net::SocketAddr) -> Provider {
    match key {
        Some(key) => Provider::fixed(Credentials {
            access_key: key.id,
            secret: Secret::new(key.secret),
            token: None,
        }),
        None => Provider::host(metadata),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_used_when_named_and_the_hosts_own_otherwise_and_its_secret_is_never_shown() {
        let key = BucketKey {
            id: "AKIDEXAMPLE".into(),
            secret: "not-a-real-secret".into(),
        };
        assert!(!format!("{key:?}").contains("not-a-real-secret"));
        let metadata = crate::METADATA;
        let given = provider(Some(key), metadata).get().expect("the key");
        assert_eq!(given.access_key, "AKIDEXAMPLE");
        assert!(matches!(provider(None, metadata), Provider::Host(_)));
    }
}
