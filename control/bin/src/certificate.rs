use tonic::{Request, Response, Status};
use virtax_cluster::apply::covers;
use virtax_cluster::proto::{
    Certificate, GivenCertificate, IssueCertificate, NoSuchCertificate, NotACertificate,
    RemoveCertificate, Removed, RenewCertificate, UpdateCertificate, certificate::Source,
    certificate::State, change::Change,
};
use virtax_control_api::certificate::certificate_server::Certificate as Service;
use virtax_control_api::certificate::{
    GetRequest, GivenRequest, IssueRequest, ListAnswer, ListRequest, ReadyRequest, RemoveAnswer,
    RemoveRequest, RenewRequest, UpdateRequest,
};
use virtax_machine::proto::{NoSuchSecret, SecretRef};
use x509_parser::extensions::GeneralName;
use x509_parser::pem::parse_x509_pem;

use crate::api::{Api, Kind, new_id, now};
use crate::failure::refused;
use crate::things::matches;

#[derive(Debug, PartialEq)]
pub struct Read {
    pub hostnames: Vec<String>,
    pub expires: i64,
}

pub fn read(certificate: &[u8], key: &[u8]) -> Option<Read> {
    let (_, key) = parse_x509_pem(key).ok()?;
    if !key.label.ends_with("PRIVATE KEY") {
        return None;
    }
    let (_, pem) = parse_x509_pem(certificate).ok()?;
    let parsed = pem.parse_x509().ok()?;
    let mut hostnames: Vec<String> = parsed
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
    if hostnames.is_empty() {
        hostnames.extend(
            parsed
                .subject()
                .iter_common_name()
                .filter_map(|name| name.as_str().ok())
                .map(str::to_lowercase),
        );
    }
    (!hostnames.is_empty()).then(|| Read {
        hostnames,
        expires: parsed.validity().not_after.timestamp(),
    })
}

impl Api {
    fn secret(&self, secret: &SecretRef) -> Result<Vec<u8>, Status> {
        let missing = || {
            refused(&NoSuchSecret {
                secret: Some(secret.clone()),
            })
        };
        let state = self.state();
        let sealed = state
            .stores
            .iter()
            .find(|kept| {
                kept.store
                    .as_ref()
                    .is_some_and(|store| store.id == secret.store)
            })
            .and_then(|kept| kept.sealed.get(&secret.name))
            .ok_or_else(missing)?;
        let key = self.cluster.common().kek.as_ref().ok_or_else(|| {
            Status::failed_precondition("the configuration has no kek to keep secrets with")
        })?;
        virtax_cluster::kek::open(key, sealed).map_err(|error| Status::internal(error.to_string()))
    }
}

fn state_of(certificate: &Certificate) -> State {
    State::try_from(certificate.state).unwrap_or(State::Pending)
}

#[tonic::async_trait]
impl Service for Api {
    async fn given(&self, request: Request<GivenRequest>) -> Result<Response<Certificate>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        let certificate = request.certificate.unwrap_or_default();
        let key = request.key.unwrap_or_default();
        let read = read(&self.secret(&certificate)?, &self.secret(&key)?).ok_or_else(|| {
            refused(&NotACertificate {
                certificate: Some(certificate.clone()),
                key: Some(key.clone()),
            })
        })?;
        self.propose(Change::GivenCertificate(GivenCertificate {
            id: new_id(Kind::Certificate)?,
            made: Some(now()),
            certificate: Some(certificate),
            key: Some(key),
            hostnames: read.hostnames,
            expires: Some(prost_types::Timestamp {
                seconds: read.expires,
                nanos: 0,
            }),
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn issue(&self, request: Request<IssueRequest>) -> Result<Response<Certificate>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        let issuer = self.chosen(&request.issuer)?;
        self.propose(Change::IssueCertificate(IssueCertificate {
            id: new_id(Kind::Certificate)?,
            made: Some(now()),
            hostnames: request.hostnames,
            issuer: Some(issuer),
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn get(&self, request: Request<GetRequest>) -> Result<Response<Certificate>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.state()
            .certificates
            .iter()
            .cloned()
            .filter_map(|kept| kept.certificate)
            .find(|certificate| certificate.id == request.certificate)
            .map(Response::new)
            .ok_or_else(|| {
                refused(&NoSuchCertificate {
                    certificate: request.certificate,
                })
            })
    }

    async fn list(&self, request: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        let covering = request
            .covering
            .as_deref()
            .map(virtax_cluster::apply::dns_name);
        Ok(Response::new(ListAnswer {
            certificates: self
                .state()
                .certificates
                .iter().cloned()
                .filter_map(|kept| kept.certificate)
                .filter(|certificate| {
                    request.issuer.as_ref().is_none_or(|issuer| {
                        matches!(&certificate.source, Some(Source::Issuer(from)) if from.issuer == *issuer)
                    })
                })
                .filter(|certificate| {
                    covering.as_ref().is_none_or(|name| {
                        certificate
                            .hostnames
                            .iter()
                            .any(|hostname| covers(hostname, name))
                    })
                })
                .filter(|certificate| matches(certificate, request.matching.as_ref()))
                .collect(),
        }))
    }

    async fn update(
        &self,
        request: Request<UpdateRequest>,
    ) -> Result<Response<Certificate>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::UpdateCertificate(UpdateCertificate {
            certificate: request.certificate,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn ready(&self, request: Request<ReadyRequest>) -> Result<Response<Certificate>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.until_found(|state| {
            match state
                .certificates
                .iter()
                .filter_map(|kept| kept.certificate.as_ref())
                .find(|certificate| certificate.id == request.certificate)
            {
                None => Some(Err(refused(&NoSuchCertificate {
                    certificate: request.certificate.clone(),
                }))),
                Some(certificate) if state_of(certificate) != State::Pending => {
                    Some(Ok(certificate.clone()))
                }
                Some(_) => None,
            }
        })
        .await
        .map(Response::new)
    }

    async fn renew(&self, request: Request<RenewRequest>) -> Result<Response<Certificate>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::RenewCertificate(RenewCertificate {
            certificate: request.certificate,
        }))
        .await
        .map(Response::new)
    }

    async fn remove(
        &self,
        request: Request<RemoveRequest>,
    ) -> Result<Response<RemoveAnswer>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose::<Removed>(Change::RemoveCertificate(RemoveCertificate {
            certificate: request.certificate,
        }))
        .await
        .map(|removed| {
            Response::new(RemoveAnswer {
                removed: removed.removed,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CERTIFICATE: &[u8] = include_bytes!("../tests/fixtures/certificate.pem");
    const KEY: &[u8] = include_bytes!("../tests/fixtures/key.pem");

    #[test]
    fn a_given_certificate_says_the_names_it_covers_and_when_it_runs_out() {
        let read = read(CERTIFICATE, KEY).unwrap();
        assert_eq!(read.hostnames, ["app.example.com", "*.preview.example.com"]);
        assert!(read.expires > 2_000_000_000);
        assert_eq!(super::read(KEY, KEY), None);
        assert_eq!(super::read(CERTIFICATE, CERTIFICATE), None);
        assert_eq!(super::read(b"nonsense", KEY), None);
    }
}
