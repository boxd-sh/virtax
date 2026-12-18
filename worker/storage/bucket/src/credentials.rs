//! Where a storage server's requests to a bucket get the key they are
//! signed with: the one place that decides it, so that a key kept elsewhere
//! later changes this file and nothing else.

use std::fmt;

/// A key of the store: its id and its secret, as the configuration has
/// them in clear (the owner's ruling of 18 December 2026; see the spec's
/// `secretsInTheFile`).
#[derive(Clone, PartialEq, Eq)]
pub struct Key {
    pub id: String,
    pub secret: String,
}

/// Never the secret, in a log or an error.
impl fmt::Debug for Key {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Key")
            .field("id", &self.id)
            .field("secret", &"(not shown)")
            .finish()
    }
}

/// What a bucket's requests are signed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credentials {
    /// The key the configuration names.
    Key(Key),
    /// The host's own credentials from the store, such as an instance's
    /// role: the configuration names no key.
    Host,
}

/// The credentials of a bucket whose configuration names `key`, or none.
pub fn credentials(key: Option<Key>) -> Credentials {
    match key {
        Some(key) => Credentials::Key(key),
        None => Credentials::Host,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_used_when_named_and_the_hosts_own_otherwise_and_its_secret_is_never_shown() {
        let key = Key {
            id: "AKIDEXAMPLE".into(),
            secret: "not-a-real-secret".into(),
        };
        assert!(!format!("{key:?}").contains("not-a-real-secret"));
        assert_eq!(credentials(Some(key.clone())), Credentials::Key(key));
        assert_eq!(credentials(None), Credentials::Host);
    }
}
