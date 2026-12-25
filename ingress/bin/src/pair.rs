//! Whether a certificate made elsewhere can be shown from its two secrets:
//! they hold a certificate and the key that goes with it, and it covers
//! every host the certificate is on. The two are set one after the other,
//! so for a moment they need not go together; until they do, the pair shown
//! before goes on being shown.

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::CertifiedKey;
use x509_parser::extensions::GeneralName;

/// Why `chain` and `key` cannot be shown for `hosts`, or nothing when they
/// can: a host is covered as TLS matches it, by one of the certificate's
/// names, or one level under a `*.` one.
pub fn unshowable(chain: &str, key: &str, hosts: &[String]) -> Option<String> {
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
    if CertifiedKey::new(certificates.clone(), signing)
        .keys_match()
        .is_err()
    {
        return Some("its key does not go with its certificate".to_owned());
    }
    let Ok((_, parsed)) = x509_parser::parse_x509_certificate(&certificates[0]) else {
        return Some("its certificate cannot be read".to_owned());
    };
    let mut names: Vec<String> = parsed
        .subject_alternative_name()
        .ok()
        .flatten()
        .into_iter()
        .flat_map(|names| names.value.general_names.iter())
        .filter_map(|name| match name {
            GeneralName::DNSName(name) => Some(name.to_lowercase()),
            _ => None,
        })
        .collect();
    if names.is_empty() {
        names.extend(
            parsed
                .subject()
                .iter_common_name()
                .filter_map(|name| name.as_str().ok())
                .map(str::to_lowercase),
        );
    }
    let uncovered: Vec<&str> = hosts
        .iter()
        .map(String::as_str)
        .filter(|host| {
            !names
                .iter()
                .any(|name| virtax_cluster::apply::covers(name, host))
        })
        .collect();
    match uncovered.is_empty() {
        true => None,
        false => Some(format!(
            "its certificate does not cover {}",
            uncovered.join(", ")
        )),
    }
}

#[cfg(test)]
mod tests;
