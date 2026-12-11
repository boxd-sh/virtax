use tonic::{Request, Response, Status};
use virtax_cluster::configuration::{Challenge, Issuer};
use virtax_cluster::proto::{self, IssuerChosen, IssuerSeen, NoIssuer, NoSuchIssuer, Proof};
use virtax_control_api::issuer::issuer_server::Issuer as Service;
use virtax_control_api::issuer::{GetAnswer, GetRequest, ListAnswer, ListRequest};

use crate::api::Api;
use crate::failure::refused;

fn seen(issuer: &Issuer) -> IssuerSeen {
    use proto::issuer_seen::{self, Kind};
    let kind = match issuer {
        Issuer::Ca(ca) => Kind::Ca(issuer_seen::Ca {
            name: ca.name.to_string(),
            certificate: ca.certificate.to_string(),
            days: ca.days,
        }),
        Issuer::Acme(acme) => Kind::Acme(issuer_seen::Acme {
            name: acme.name.to_string(),
            directory: acme.directory.clone(),
            email: acme.email.clone(),
            account: acme
                .account
                .as_ref()
                .and_then(|account| account.key_id())
                .map(|key_id| issuer_seen::acme::Account {
                    key_id: key_id.expose().to_owned(),
                }),
            challenge: acme
                .challenges
                .first()
                .map_or(0, |first| challenge(*first) as i32),
            challenges: acme
                .challenges
                .iter()
                .map(|each| challenge(*each) as i32)
                .collect(),
        }),
    };
    IssuerSeen { kind: Some(kind) }
}

fn challenge(challenge: Challenge) -> proto::Challenge {
    match challenge {
        Challenge::Http01 => proto::Challenge::Http01,
        Challenge::Dns01 => proto::Challenge::Dns01,
    }
}

fn proof(issuer: &Issuer) -> Proof {
    match issuer {
        Issuer::Ca(_) => Proof::Signed,
        Issuer::Acme(acme) => match (
            acme.proves(Challenge::Dns01),
            acme.proves(Challenge::Http01),
        ) {
            (true, true) => Proof::Either,
            (false, _) => Proof::Http01,
            (true, false) => Proof::Dns01,
        },
    }
}

impl Api {
    fn issuer(&self, name: &str) -> Result<&Issuer, Status> {
        self.cluster
            .common()
            .issuers
            .iter()
            .find(|issuer| issuer.name().as_str() == name)
            .ok_or_else(|| {
                refused(&NoSuchIssuer {
                    issuer: name.to_owned(),
                })
            })
    }

    pub fn chosen(&self, name: &str) -> Result<IssuerChosen, Status> {
        let issuer = self.issuer(name)?;
        Ok(IssuerChosen {
            name: issuer.name().to_string(),
            proof: proof(issuer) as i32,
        })
    }

    pub fn default_issuer(&self) -> Result<IssuerChosen, Status> {
        let name = self
            .cluster
            .common()
            .default_issuer
            .as_ref()
            .ok_or_else(|| refused(&NoIssuer {}))?;
        self.chosen(name.as_str())
    }
}

#[tonic::async_trait]
impl Service for Api {
    async fn get(&self, request: Request<GetRequest>) -> Result<Response<GetAnswer>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        let issuer = self.issuer(&request.issuer)?;
        Ok(Response::new(GetAnswer {
            issuer: Some(seen(issuer)),
            default: self.cluster.common().default_issuer.as_ref() == Some(issuer.name()),
        }))
    }

    async fn list(&self, _: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        let common = self.cluster.common();
        Ok(Response::new(ListAnswer {
            issuers: common.issuers.iter().map(seen).collect(),
            default: common.default_issuer.as_ref().map(ToString::to_string),
        }))
    }
}
