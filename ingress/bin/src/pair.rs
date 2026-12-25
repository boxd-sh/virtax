//! Whether a certificate made elsewhere can be taken from its two secrets:
//! they hold a certificate and the key that goes with it. The two are set
//! one after the other, so for a moment they need not go together; until
//! they do, the pair taken before goes on being shown. Each host is then
//! shown the pair that covers it.

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::CertifiedKey;
use x509_parser::extensions::GeneralName;

/// Why `chain` and `key` cannot be shown, or nothing when they can: a PEM
/// certificate, and a key that signs and goes with it. Which hosts it is for
/// is asked of each host as its certificate is chosen.
pub fn unshowable(chain: &str, key: &str) -> Option<String> {
    let certificates =
        match CertificateDer::pem_slice_iter(chain.as_bytes()).collect::<Result<Vec<_>, _>>() {
            Ok(certificates) if !certificates.is_empty() => certificates,
            _ => return Some("its certificate's secret holds no PEM certificate".to_owned()),
        };
    let Ok(key) = PrivateKeyDer::from_pem_slice(key.as_bytes()) else {
        return Some("its key's secret holds no PEM private key".to_owned());
    };
    let Ok(signing) = rustls::crypto::ring::default_provider()
        .key_provider
        .load_private_key(key)
    else {
        return Some("its key cannot sign".to_owned());
    };
    CertifiedKey::new(certificates, signing)
        .keys_match()
        .err()
        .map(|_| "its key does not go with its certificate".to_owned())
}

/// The names in DNS a pair's certificate is for: its DNS names alone, as
/// clients match them (a subject's common name is not one).
pub fn names(chain: &str) -> Vec<String> {
    let Some(Ok(first)) = CertificateDer::pem_slice_iter(chain.as_bytes()).next() else {
        return Vec::new();
    };
    let Ok((_, parsed)) = x509_parser::parse_x509_certificate(&first) else {
        return Vec::new();
    };
    parsed
        .subject_alternative_name()
        .ok()
        .flatten()
        .into_iter()
        .flat_map(|names| names.value.general_names.iter())
        .filter_map(|name| match name {
            GeneralName::DNSName(name) => Some(name.to_lowercase()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests;
