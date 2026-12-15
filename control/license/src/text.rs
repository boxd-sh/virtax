use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use prost::Message;

use crate::standing::At;
use crate::wire::{Payload, Signed};
use crate::{
    ClusterId, FORMAT, Feature, GRACE_AT_MOST_DAYS, License, LicenseId, MOST_BYTES, Terms,
};

pub const PREFIX: &str = "virtax-lic";
pub const CONTEXT: &[u8; 18] = b"virtax-license-v1\0";
const LATEST_TIME: i64 = 253_402_300_799;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, thiserror::Error)]
pub enum Rejection {
    #[error("The text is not a virtax license.")]
    NotALicense,
    #[error("The license was made for a newer virtax. Upgrade the cluster, then install it.")]
    NewerFormat,
    #[error("The license is signed by a key this build of virtax does not know.")]
    UnknownKey,
    #[error("The license's signature does not hold. The text may be cut short or changed.")]
    BadSignature,
    #[error("The license is for another cluster.")]
    OtherCluster,
    #[error("An evaluation license names the cluster it is for, and this one names none.")]
    UnboundEvaluation,
    #[error("The license's dates do not read.")]
    BadDates,
}

impl Rejection {
    pub const ALL: [Self; 7] = [
        Self::NotALicense,
        Self::NewerFormat,
        Self::UnknownKey,
        Self::BadSignature,
        Self::OtherCluster,
        Self::UnboundEvaluation,
        Self::BadDates,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::NotALicense => "not-a-license",
            Self::NewerFormat => "newer-format",
            Self::UnknownKey => "unknown-key",
            Self::BadSignature => "bad-signature",
            Self::OtherCluster => "other-cluster",
            Self::UnboundEvaluation => "unbound-evaluation",
            Self::BadDates => "bad-dates",
        }
    }
}

pub struct Read {
    pub key: u32,
    pub payload: Vec<u8>,
    pub signature: [u8; 64],
}

pub fn signed(text: &str) -> Result<Read, Rejection> {
    let text = text.trim();
    if text.len() > MOST_BYTES {
        return Err(Rejection::NotALicense);
    }
    let rest = text.strip_prefix(PREFIX).ok_or(Rejection::NotALicense)?;
    let (number, encoded) = rest.split_once('_').ok_or(Rejection::NotALicense)?;
    if format_number(number)? != FORMAT {
        return Err(Rejection::NewerFormat);
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| Rejection::NotALicense)?;
    let signed = Signed::decode(bytes.as_slice()).map_err(|_| Rejection::NotALicense)?;
    let signature =
        <[u8; 64]>::try_from(signed.signature.as_slice()).map_err(|_| Rejection::NotALicense)?;
    Ok(Read {
        key: signed.key,
        payload: signed.payload,
        signature,
    })
}

fn format_number(digits: &str) -> Result<u32, Rejection> {
    let number = digits.bytes().all(|c| c.is_ascii_digit()) && !digits.starts_with('0');
    match digits.parse::<u32>() {
        _ if !number || digits.is_empty() => Err(Rejection::NotALicense),
        Ok(format) => Ok(format),
        Err(_) => Err(Rejection::NewerFormat),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken<'a> {
    In(Option<&'a ClusterId>),
    InAnyCluster,
}

pub fn named(payload: &[u8], taken: Taken<'_>) -> Result<License, Rejection> {
    let payload = Payload::decode(payload).map_err(|_| Rejection::NotALicense)?;
    if payload.format != FORMAT {
        return Err(if payload.format > FORMAT {
            Rejection::NewerFormat
        } else {
            Rejection::NotALicense
        });
    }
    let id = <[u8; 16]>::try_from(payload.id.as_slice()).map_err(|_| Rejection::NotALicense)?;
    let bound = match payload.cluster.as_deref() {
        None => None,
        Some(named) => {
            let named = named
                .parse::<ClusterId>()
                .map_err(|_| Rejection::OtherCluster)?;
            if let Taken::In(cluster) = taken
                && cluster != Some(&named)
            {
                return Err(Rejection::OtherCluster);
            }
            Some(named)
        }
    };
    let terms = Terms::of_number(payload.terms);
    if bound.is_none() && terms == Some(Terms::Evaluation) {
        return Err(Rejection::UnboundEvaluation);
    }
    let dates_read = payload.expires != 0
        && (0..=LATEST_TIME).contains(&payload.issued)
        && (payload.issued..=LATEST_TIME).contains(&payload.expires);
    if !dates_read {
        return Err(Rejection::BadDates);
    }
    let mut features: Vec<Feature> = payload
        .features
        .iter()
        .filter_map(|number| Feature::of_number(*number))
        .collect();
    features.sort_unstable();
    features.dedup();
    Ok(License {
        id: LicenseId::new(id),
        licensee: payload.licensee,
        issued: At(payload.issued),
        expires: At(payload.expires),
        grace_days: payload.grace_days.min(GRACE_AT_MOST_DAYS),
        terms,
        cluster: bound,
        features,
    })
}
