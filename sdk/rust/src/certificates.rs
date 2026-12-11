//! Issuers, which the configuration has, and the certificates the ingress nodes show for hosts' names.

use std::collections::BTreeMap;
use std::time::SystemTime;

use virtax_client::api::{certificate as api, issuer as issuers_api};
use virtax_cluster_proto as cluster;

use crate::Error;
use crate::client::Client;
use crate::ids::{CertificateId, IssuerName};
use crate::machine::SecretRef;
use crate::wire::{self, Describing, Matching, describing, matching, sends};
use crate::words::words;

words! {
    /// How an ACME issuer proves a name.
    Challenge, "challenge" {
        /// The authority asks for a file on port 80 of each name, and the ingress nodes answer it.
        Http01 => "http-01",
        /// The authority asks for a TXT record under each name, and the cluster puts it in the name's zone.
        Dns01 => "dns-01",
    }
}

/// A certificate authority whose certificate and key the cluster holds.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CaIssuer {
    /// Its name.
    pub name: IssuerName,
    /// Its certificate, in PEM.
    pub certificate: String,
    /// How many days each certificate it signs lasts; 90 when not given.
    pub days: Option<u32>,
}

/// An ACME certificate authority, such as Let's Encrypt or ZeroSSL.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct AcmeIssuer {
    /// Its name.
    pub name: IssuerName,
    /// The address of the authority's ACME directory.
    pub directory: String,
    /// The address the authority writes to.
    pub email: Option<String>,
    /// The key id of the account the cluster's account is bound to, for an authority that wants one.
    pub key_id: Option<String>,
    /// The ways it may prove a name.
    pub challenges: Vec<Challenge>,
}

/// An issuer, as the control API shows it: never a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Issuer {
    /// A certificate authority whose key the cluster holds.
    Ca(CaIssuer),
    /// An ACME certificate authority.
    Acme(AcmeIssuer),
}

impl Issuer {
    /// Its name.
    #[must_use]
    pub fn name(&self) -> &IssuerName {
        match self {
            Self::Ca(ca) => &ca.name,
            Self::Acme(acme) => &acme.name,
        }
    }

    fn from_wire(seen: cluster::IssuerSeen) -> Option<Self> {
        Some(match seen.kind? {
            cluster::issuer_seen::Kind::Ca(ca) => Self::Ca(CaIssuer {
                name: ca.name.into(),
                certificate: ca.certificate,
                days: ca.days,
            }),
            cluster::issuer_seen::Kind::Acme(acme) => Self::Acme(AcmeIssuer {
                challenges: acme
                    .challenges()
                    .map(|challenge| match challenge {
                        cluster::Challenge::Http01 => Challenge::Http01,
                        cluster::Challenge::Dns01 => Challenge::Dns01,
                    })
                    .collect(),
                name: acme.name.into(),
                directory: acme.directory,
                email: acme.email,
                key_id: acme.account.map(|account| account.key_id),
            }),
        })
    }
}

/// One issuer, and whether it is the default: [`Issuers::get`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct IssuerFound {
    /// The issuer.
    pub issuer: Issuer,
    /// Whether a host that names neither a certificate nor an issuer gets its certificate from it.
    pub default: bool,
}

/// Every issuer, and which is the default: [`Issuers::list`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct IssuerList {
    /// The issuers.
    pub issuers: Vec<Issuer>,
    /// The one a host that names neither a certificate nor an issuer gets its certificate from.
    pub default: Option<IssuerName>,
}

words! {
    /// Where a certificate is in its life.
    CertificateState, "state of a certificate" {
        /// Being got from its issuer for the first time.
        Pending => "pending",
        /// Valid, and shown wherever it is used.
        Issued => "issued",
        /// The issuer would not give it: `why` says what went wrong.
        Failed => "failed",
        /// It ran out before a new one came.
        Expired => "expired",
    }
}

/// Where a certificate comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CertificateSource {
    /// Made elsewhere and kept in two secrets: the cluster never changes it.
    Secrets {
        /// The secret that holds the certificate.
        certificate: SecretRef,
        /// The secret that holds its key.
        key: SecretRef,
    },
    /// Got from an issuer, and got anew before it runs out.
    Issuer {
        /// The issuer.
        issuer: IssuerName,
    },
}

/// A certificate, as the cluster has it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Certificate {
    /// Its id.
    pub id: CertificateId,
    /// The names in DNS it covers.
    pub hostnames: Vec<String>,
    /// Where it comes from.
    pub source: Option<CertificateSource>,
    /// Where it is in its life.
    pub state: CertificateState,
    /// Why it failed, in the authority's words where it gave any.
    pub why: Option<String>,
    /// When it runs out.
    pub expires: Option<SystemTime>,
    /// Its name; empty when it was given none.
    pub name: String,
    /// Its labels.
    pub labels: BTreeMap<String, String>,
    /// Its tags.
    pub tags: Vec<String>,
    /// When it was made.
    pub made: Option<SystemTime>,
}

fn secret(secret: Option<virtax_machine::proto::SecretRef>) -> SecretRef {
    let secret = secret.unwrap_or_default();
    SecretRef::new(secret.store, secret.name)
}

impl Certificate {
    fn from_wire(certificate: cluster::Certificate) -> Self {
        Self {
            state: match certificate.state() {
                cluster::certificate::State::Pending => CertificateState::Pending,
                cluster::certificate::State::Issued => CertificateState::Issued,
                cluster::certificate::State::Failed => CertificateState::Failed,
                cluster::certificate::State::Expired => CertificateState::Expired,
            },
            id: certificate.id.into(),
            hostnames: certificate.hostnames,
            source: certificate.source.map(|source| match source {
                cluster::certificate::Source::Secrets(secrets) => CertificateSource::Secrets {
                    certificate: secret(secrets.certificate),
                    key: secret(secrets.key),
                },
                cluster::certificate::Source::Issuer(from) => CertificateSource::Issuer {
                    issuer: from.issuer.into(),
                },
            }),
            why: certificate.why,
            expires: wire::time(certificate.expires.as_ref()),
            name: certificate.name,
            labels: wire::labels(certificate.labels),
            tags: certificate.tags,
            made: wire::time(certificate.made.as_ref()),
        }
    }
}

impl Client {
    /// The issuers the cluster's configuration has.
    #[must_use]
    pub fn issuers(&self) -> Issuers {
        Issuers {
            client: self.clone(),
        }
    }

    /// Making and finding certificates.
    #[must_use]
    pub fn certificates(&self) -> Certificates {
        Certificates {
            client: self.clone(),
        }
    }

    /// One certificate, by its id.
    #[must_use]
    pub fn certificate(&self, id: impl Into<CertificateId>) -> CertificateHandle {
        CertificateHandle {
            client: self.clone(),
            id: id.into(),
        }
    }
}

/// The issuers: [`Client::issuers`]. They are configuration, not something a caller makes.
#[derive(Clone, Debug)]
pub struct Issuers {
    client: Client,
}

impl Issuers {
    /// One issuer, and whether it is the default.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchIssuer`](crate::Missing::NoSuchIssuer) when the configuration has none of this name.
    pub async fn get(&self, name: impl Into<IssuerName>) -> Result<IssuerFound, Error> {
        let name = name.into();
        let request = issuers_api::GetRequest {
            issuer: name.clone().into(),
        };
        let answer = self
            .client
            .services
            .issuer
            .clone()
            .get(request)
            .await?
            .into_inner();
        let issuer = answer
            .issuer
            .and_then(Issuer::from_wire)
            .ok_or(Error::Missing(crate::Missing::NoSuchIssuer {
                issuer: name,
            }))?;
        Ok(IssuerFound {
            issuer,
            default: answer.default,
        })
    }

    /// Every issuer, and which is the default.
    ///
    /// # Errors
    ///
    /// When the control API cannot answer.
    pub async fn list(&self) -> Result<IssuerList, Error> {
        let answer = self
            .client
            .services
            .issuer
            .clone()
            .list(issuers_api::ListRequest {})
            .await?
            .into_inner();
        Ok(IssuerList {
            issuers: answer
                .issuers
                .into_iter()
                .filter_map(Issuer::from_wire)
                .collect(),
            default: answer.default.map(IssuerName::from),
        })
    }
}

/// Making and finding certificates: [`Client::certificates`].
#[derive(Clone, Debug)]
pub struct Certificates {
    client: Client,
}

impl Certificates {
    /// A certificate made elsewhere, kept in two secrets: one that holds the certificate and one that holds its key.
    /// Its names are read from it, and it is renewed by setting the two secrets anew.
    pub fn given(&self, certificate: SecretRef, key: SecretRef) -> GivenCertificate {
        GivenCertificate {
            client: self.client.clone(),
            certificate,
            key,
            described: Describing::default(),
        }
    }

    /// A certificate for these names that the cluster gets from the issuer
    /// [`IssueCertificate::issuer`] names: one must be named. It answers at once;
    /// [`CertificateHandle::ready`] answers once it is issued or has failed.
    ///
    /// # Errors
    ///
    /// [`Invalid::NotGiven`](crate::Invalid::NotGiven) naming `issuer`, before anything is sent,
    /// when no issuer was named.
    pub fn issue<H: Into<String>>(
        &self,
        hostnames: impl IntoIterator<Item = H>,
    ) -> IssueCertificate {
        IssueCertificate {
            client: self.client.clone(),
            hostnames: hostnames.into_iter().map(Into::into).collect(),
            issuer: None,
            described: Describing::default(),
        }
    }

    /// One certificate.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchCertificate`](crate::Missing::NoSuchCertificate) when there is none of this id.
    pub async fn get(&self, id: impl Into<CertificateId>) -> Result<Certificate, Error> {
        let request = api::GetRequest {
            certificate: id.into().into(),
        };
        let certificate = self
            .client
            .services
            .certificate
            .clone()
            .get(request)
            .await?;
        Ok(Certificate::from_wire(certificate.into_inner()))
    }

    /// Every certificate, or fewer when the list is narrowed.
    pub fn list(&self) -> ListCertificates {
        ListCertificates {
            client: self.client.clone(),
            request: api::ListRequest::default(),
            matching: Matching::default(),
        }
    }
}

/// One certificate: [`Client::certificate`].
#[derive(Clone, Debug)]
pub struct CertificateHandle {
    client: Client,
    id: CertificateId,
}

impl CertificateHandle {
    /// Its id.
    #[must_use]
    pub fn id(&self) -> &CertificateId {
        &self.id
    }

    /// The certificate as the cluster has it now.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchCertificate`](crate::Missing::NoSuchCertificate) when there is none of this id.
    pub async fn get(&self) -> Result<Certificate, Error> {
        self.client.certificates().get(&self.id).await
    }

    /// Changes its name, labels or tags.
    pub fn update(&self) -> UpdateCertificate {
        UpdateCertificate {
            client: self.client.clone(),
            id: self.id.clone(),
            described: Describing::default(),
        }
    }

    /// Answers once the certificate is issued or has failed, however long that takes.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchCertificate`](crate::Missing::NoSuchCertificate) when there is none of this id.
    pub async fn ready(&self) -> Result<Certificate, Error> {
        let request = api::ReadyRequest {
            certificate: self.id.clone().into(),
        };
        let certificate = self
            .client
            .services
            .certificate
            .clone()
            .ready(request)
            .await?;
        Ok(Certificate::from_wire(certificate.into_inner()))
    }

    /// Gets a certificate from an issuer anew, now.
    ///
    /// # Errors
    ///
    /// [`Invalid::NotIssued`](crate::Invalid::NotIssued) for a certificate given in secrets.
    pub async fn renew(&self) -> Result<Certificate, Error> {
        let request = api::RenewRequest {
            certificate: self.id.clone().into(),
        };
        let certificate = self
            .client
            .services
            .certificate
            .clone()
            .renew(request)
            .await?;
        Ok(Certificate::from_wire(certificate.into_inner()))
    }

    /// Removes a certificate that no host shows.
    ///
    /// # Errors
    ///
    /// [`Conflict::CertificateInUse`](crate::Conflict::CertificateInUse) while hosts still show it.
    pub async fn remove(&self) -> Result<CertificateId, Error> {
        let request = api::RemoveRequest {
            certificate: self.id.clone().into(),
        };
        let removed = self
            .client
            .services
            .certificate
            .clone()
            .remove(request)
            .await?;
        Ok(removed.into_inner().removed.into())
    }
}

/// Keeps a certificate made elsewhere: [`Certificates::given`].
#[derive(Clone, Debug)]
#[must_use = "nothing is kept until this is awaited"]
pub struct GivenCertificate {
    client: Client,
    certificate: SecretRef,
    key: SecretRef,
    described: Describing,
}

impl GivenCertificate {
    describing!();
}

sends!(GivenCertificate => Certificate, |this| {
    let request = api::GivenRequest {
        certificate: Some(this.certificate.wire()),
        key: Some(this.key.wire()),
        described: this.described.wire(),
    };
    let certificate = this.client.services.certificate.clone().given(request).await?;
    Ok(Certificate::from_wire(certificate.into_inner()))
});

/// Gets a certificate from an issuer: [`Certificates::issue`].
#[derive(Clone, Debug)]
#[must_use = "nothing is asked for until this is awaited"]
pub struct IssueCertificate {
    client: Client,
    hostnames: Vec<String>,
    issuer: Option<IssuerName>,
    described: Describing,
}

impl IssueCertificate {
    /// From this issuer: the one a certificate is asked of.
    pub fn issuer(mut self, issuer: impl Into<IssuerName>) -> Self {
        self.issuer = Some(issuer.into());
        self
    }

    describing!();
}

sends!(IssueCertificate => Certificate, |this| {
    let Some(issuer) = this.issuer else {
        return Err(Error::Invalid(crate::Invalid::NotGiven {
            field: String::from("issuer"),
        }));
    };
    let request = api::IssueRequest {
        hostnames: this.hostnames,
        issuer: issuer.into(),
        described: this.described.wire(),
    };
    let certificate = this.client.services.certificate.clone().issue(request).await?;
    Ok(Certificate::from_wire(certificate.into_inner()))
});

/// Changes a certificate's name, labels or tags: [`CertificateHandle::update`].
#[derive(Clone, Debug)]
#[must_use = "nothing changes until this is awaited"]
pub struct UpdateCertificate {
    client: Client,
    id: CertificateId,
    described: Describing,
}

impl UpdateCertificate {
    describing!();
}

sends!(UpdateCertificate => Certificate, |this| {
    let request = api::UpdateRequest {
        certificate: this.id.into(),
        described: this.described.wire(),
    };
    let certificate = this.client.services.certificate.clone().update(request).await?;
    Ok(Certificate::from_wire(certificate.into_inner()))
});

/// Lists certificates: narrow it with its methods, then `.await` it.
#[derive(Debug)]
#[must_use = "a list is asked for only when it is awaited"]
pub struct ListCertificates {
    client: Client,
    request: api::ListRequest,
    matching: Matching,
}

impl ListCertificates {
    /// Only those from this issuer.
    pub fn issuer(mut self, issuer: impl Into<IssuerName>) -> Self {
        self.request.issuer = Some(issuer.into().into());
        self
    }

    /// Only those that cover this name in DNS.
    pub fn covering(mut self, hostname: impl Into<String>) -> Self {
        self.request.covering = Some(hostname.into());
        self
    }

    matching!();
}

sends!(ListCertificates => Vec<Certificate>, |this| {
    let mut request = this.request;
    request.matching = this.matching.wire();
    let list = this.client.services.certificate.clone().list(request).await?;
    Ok(list.into_inner().certificates.into_iter().map(Certificate::from_wire).collect())
});
