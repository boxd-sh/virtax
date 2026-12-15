//! The cluster's license: boxd's word about one installation, which limits nothing. Its text is given to install it
//! and is never given back.

use std::time::SystemTime;

use virtax_client::api::license as api;

use crate::Error;
use crate::client::Client;
use crate::ids::{ClusterId, LicenseId};
use crate::wire;

/// Something a license adds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Feature {
    /// The cluster's configuration may turn off the usage reports it sends boxd.
    UsageReportsOptOut,
}

impl Feature {
    /// The feature's name, such as `usage-reports-opt-out`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::UsageReportsOptOut => "usage-reports-opt-out",
        }
    }

    pub(crate) fn from_wire(feature: i32) -> Option<Self> {
        match api::Feature::try_from(feature).ok()? {
            api::Feature::UsageReportsOptOut => Some(Self::UsageReportsOptOut),
        }
    }
}

/// Under which terms of virtax's own license boxd gave a license out. It limits nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Terms {
    /// For a use that is not commercial.
    Noncommercial,
    /// For a small company, under the exception virtax's license makes for one.
    SmallCompany,
    /// For an evaluation, which lasts as long as the license does.
    Evaluation,
    /// Under a commercial agreement with boxd.
    Commercial,
}

impl Terms {
    /// The terms' name, such as `small-company`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Noncommercial => "noncommercial",
            Self::SmallCompany => "small-company",
            Self::Evaluation => "evaluation",
            Self::Commercial => "commercial",
        }
    }

    /// The words a person is told, such as `Small Company Exception`.
    #[must_use]
    pub const fn said(self) -> &'static str {
        match self {
            Self::Noncommercial => "Noncommercial use",
            Self::SmallCompany => "Small Company Exception",
            Self::Evaluation => "Evaluation",
            Self::Commercial => "Commercial license",
        }
    }

    fn from_wire(terms: i32) -> Option<Self> {
        Some(match api::Terms::try_from(terms).ok()? {
            api::Terms::Noncommercial => Self::Noncommercial,
            api::Terms::SmallCompany => Self::SmallCompany,
            api::Terms::Evaluation => Self::Evaluation,
            api::Terms::Commercial => Self::Commercial,
        })
    }
}

/// Why a text is not taken as a license.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Rejection {
    /// The text is not a virtax license.
    NotALicense,
    /// The license was made for a newer virtax.
    NewerFormat,
    /// The license is signed by a key the cluster's build does not know.
    UnknownKey,
    /// The license's signature does not hold.
    BadSignature,
    /// The license is for another cluster.
    OtherCluster,
    /// The license is an evaluation and names no cluster.
    UnboundEvaluation,
    /// The license's dates do not read.
    BadDates,
}

impl Rejection {
    /// The reason's name, such as `bad-signature`.
    #[must_use]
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

    /// The words a person is told.
    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::NotALicense => "The text is not a virtax license.",
            Self::NewerFormat => {
                "The license was made for a newer virtax. Upgrade the cluster, then install it."
            }
            Self::UnknownKey => {
                "The license is signed by a key this build of virtax does not know."
            }
            Self::BadSignature => {
                "The license's signature does not hold. The text may be cut short or changed."
            }
            Self::OtherCluster => "The license is for another cluster.",
            Self::UnboundEvaluation => {
                "An evaluation license names the cluster it is for, and this one names none."
            }
            Self::BadDates => "The license's dates do not read.",
        }
    }

    pub(crate) fn from_wire(why: i32) -> Self {
        match api::Rejection::try_from(why) {
            Ok(api::Rejection::NotALicense) | Err(_) => Self::NotALicense,
            Ok(api::Rejection::NewerFormat) => Self::NewerFormat,
            Ok(api::Rejection::UnknownKey) => Self::UnknownKey,
            Ok(api::Rejection::BadSignature) => Self::BadSignature,
            Ok(api::Rejection::OtherCluster) => Self::OtherCluster,
            Ok(api::Rejection::UnboundEvaluation) => Self::UnboundEvaluation,
            Ok(api::Rejection::BadDates) => Self::BadDates,
        }
    }
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// What a license names, read from its text once its signature holds.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct License {
    /// The license's own id.
    pub id: LicenseId,
    /// Whom boxd gave the license to, in the words boxd wrote into it.
    pub licensee: String,
    /// When it was issued.
    pub issued: Option<SystemTime>,
    /// The last instant the license stands as it was issued.
    pub expires: Option<SystemTime>,
    /// For how many days after it expires the license still stands as before; at most 30.
    pub grace: u32,
    /// The terms it was given out under; none when it names none, or terms the cluster's build does not know.
    pub terms: Option<Terms>,
    /// The one cluster the license is for; none when it is for any cluster.
    pub cluster: Option<ClusterId>,
    /// The features it names that the cluster's build knows.
    pub features: Vec<Feature>,
}

impl License {
    fn from_wire(license: api::LicenseNamed) -> Self {
        Self {
            id: license.id.into(),
            licensee: license.licensee,
            issued: wire::time(license.issued.as_ref()),
            expires: wire::time(license.expires.as_ref()),
            grace: license.grace,
            terms: license.terms.and_then(Terms::from_wire),
            cluster: license.cluster.map(Into::into),
            features: license
                .features
                .into_iter()
                .filter_map(Feature::from_wire)
                .collect(),
        }
    }
}

/// How a license that the cluster takes stands at the instant the answering node was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Standing {
    /// It expires in more than 30 days.
    Valid,
    /// It expires within 30 days.
    ExpiringSoon,
    /// It has expired, and its days of grace have not passed.
    Grace,
    /// It has expired, and its days of grace, when it has any, have passed.
    Expired,
}

impl Standing {
    /// The state's name, such as `expiring-soon`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Valid => "valid",
            Self::ExpiringSoon => "expiring-soon",
            Self::Grace => "grace",
            Self::Expired => "expired",
        }
    }
}

/// How the cluster stands with its license, as the node that answers tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Licensed {
    /// No license is installed.
    None,
    /// A license is installed and taken.
    Held {
        /// How it stands now.
        standing: Standing,
        /// What it names.
        license: License,
    },
    /// A license is installed, and the answering node's build does not take its text.
    Rejected {
        /// Why.
        why: Rejection,
    },
}

impl Licensed {
    /// The state's name: `none`, `valid`, `expiring-soon`, `grace`, `expired` or `rejected`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Held { standing, .. } => standing.name(),
            Self::Rejected { .. } => "rejected",
        }
    }
}

/// The cluster's id, and how the cluster stands with its license.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct LicenseSeen {
    /// The cluster's id; none only in a cluster made before clusters had one, until it is given one.
    pub cluster: Option<ClusterId>,
    /// How the cluster stands with its license.
    pub licensed: Licensed,
}

impl LicenseSeen {
    pub(crate) fn from_wire(seen: api::LicenseSeen) -> Result<Self, Error> {
        use api::license_seen::State;
        let held = |standing, held: api::license_seen::Held| {
            held.license
                .map(|license| Licensed::Held {
                    standing,
                    license: License::from_wire(license),
                })
                .ok_or_else(|| wire::left_out("license"))
        };
        let licensed = match seen.state.ok_or_else(|| wire::left_out("state"))? {
            State::None(_) => Licensed::None,
            State::Valid(it) => held(Standing::Valid, it)?,
            State::ExpiringSoon(it) => held(Standing::ExpiringSoon, it)?,
            State::Grace(it) => held(Standing::Grace, it)?,
            State::Expired(it) => held(Standing::Expired, it)?,
            State::Rejected(it) => Licensed::Rejected {
                why: Rejection::from_wire(it.why),
            },
        };
        Ok(Self {
            cluster: seen.cluster.map(Into::into),
            licensed,
        })
    }
}

impl Client {
    /// The cluster's license.
    #[must_use]
    pub fn license(&self) -> Licenses {
        Licenses {
            client: self.clone(),
        }
    }
}

/// The cluster's license: [`Client::license`].
#[derive(Clone, Debug)]
pub struct Licenses {
    client: Client,
}

impl Licenses {
    /// Installs the license `text`, as boxd sent it, in place of the one the cluster has, and says how the cluster
    /// stands with it.
    ///
    /// # Errors
    ///
    /// [`Invalid::NotTaken`](crate::Invalid::NotTaken) when the text is not a license the cluster takes, and
    /// [`Unavailable::RulesNotAgreed`](crate::Unavailable::RulesNotAgreed) while the cluster's nodes do not all run
    /// a build that keeps one.
    pub async fn install(&self, text: impl Into<String>) -> Result<LicenseSeen, Error> {
        let request = api::InstallRequest { text: text.into() };
        let seen = self
            .client
            .services
            .license
            .clone()
            .install(request)
            .await?;
        LicenseSeen::from_wire(seen.into_inner())
    }

    /// The cluster's id and how it stands with its license; never the license's text.
    pub async fn get(&self) -> Result<LicenseSeen, Error> {
        let seen = self
            .client
            .services
            .license
            .clone()
            .get(api::GetRequest {})
            .await?;
        LicenseSeen::from_wire(seen.into_inner())
    }

    /// Removes the cluster's license, and says how the cluster stands then: with none.
    ///
    /// # Errors
    ///
    /// [`Missing::NoLicense`](crate::Missing::NoLicense) when the cluster has none.
    pub async fn remove(&self) -> Result<LicenseSeen, Error> {
        let seen = self
            .client
            .services
            .license
            .clone()
            .remove(api::RemoveRequest {})
            .await?;
        LicenseSeen::from_wire(seen.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_license_seen_reads_whatever_state_it_is_in() {
        let named = api::LicenseNamed {
            id: String::from("000102030405060708090a0b0c0d0e0f"),
            licensee: String::from("Example-Ltd"),
            grace: 30,
            terms: Some(api::Terms::SmallCompany.into()),
            features: vec![api::Feature::UsageReportsOptOut.into()],
            ..Default::default()
        };
        let seen = LicenseSeen::from_wire(api::LicenseSeen {
            cluster: Some(String::from("00112233445566778899aabbccddeeff")),
            state: Some(api::license_seen::State::Grace(api::license_seen::Held {
                license: Some(named),
            })),
        })
        .expect("it reads");
        assert_eq!(seen.licensed.name(), "grace");
        let Licensed::Held { license, .. } = seen.licensed else {
            panic!("held");
        };
        assert_eq!(license.terms, Some(Terms::SmallCompany));
        assert_eq!(license.features, [Feature::UsageReportsOptOut]);
        let rejected = LicenseSeen::from_wire(api::LicenseSeen {
            cluster: None,
            state: Some(api::license_seen::State::Rejected(
                api::license_seen::Refused {
                    why: api::Rejection::OtherCluster.into(),
                },
            )),
        })
        .expect("it reads");
        assert_eq!(
            rejected.licensed,
            Licensed::Rejected {
                why: Rejection::OtherCluster
            }
        );
        assert!(LicenseSeen::from_wire(api::LicenseSeen::default()).is_err());
    }

    #[test]
    fn every_reason_reads_from_the_wire_with_its_name_and_words() {
        let read: Vec<(&str, &str)> = (0..7)
            .map(|why| {
                let why = Rejection::from_wire(why);
                (why.name(), why.words())
            })
            .collect();
        assert_eq!(
            read,
            [
                ("not-a-license", "The text is not a virtax license."),
                (
                    "newer-format",
                    "The license was made for a newer virtax. Upgrade the cluster, then install it."
                ),
                (
                    "unknown-key",
                    "The license is signed by a key this build of virtax does not know."
                ),
                (
                    "bad-signature",
                    "The license's signature does not hold. The text may be cut short or changed."
                ),
                ("other-cluster", "The license is for another cluster."),
                ("bad-dates", "The license's dates do not read."),
                (
                    "unbound-evaluation",
                    "An evaluation license names the cluster it is for, and this one names none."
                ),
            ]
        );
        assert_eq!(Rejection::from_wire(99), Rejection::NotALicense);
    }
}
