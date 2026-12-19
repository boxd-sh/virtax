use tonic::{Request, Response, Status};
use virtax_cluster::proto::{
    AllowHost, CertifyHost, CreateHost, Host, HostCertificate, IssuedFor, Mode, NoSuchHost,
    PointHost, ProxyHost, RemoveHost, Removed, Unneeded, UpdateHost, change::Change,
    host_certificate::Choice,
};
use virtax_control_api::host::host_server::Host as Service;
use virtax_control_api::host::{
    AllowRequest, CertificateChoice, CertifyRequest, CreateRequest, GetRequest, ListAnswer,
    ListRequest, PointRequest, ProxyProtocolRequest, ReadyRequest, RemoveAnswer, RemoveRequest,
    UpdateRequest, certificate_choice,
};

use crate::api::{Api, Kind, new_id, now};
use crate::failure::refused;
use crate::things::matches;

impl Api {
    fn shown(&self, choice: Option<CertificateChoice>) -> Result<HostCertificate, Status> {
        let issued = |issuer| -> Result<Choice, Status> {
            Ok(Choice::Issued(IssuedFor {
                id: new_id(Kind::Certificate)?,
                made: Some(now()),
                issuer: Some(issuer),
            }))
        };
        let choice = match choice.and_then(|choice| choice.choice) {
            Some(certificate_choice::Choice::Certificate(certificate)) => {
                Choice::Certificate(certificate)
            }
            Some(certificate_choice::Choice::Issuer(issuer)) => issued(self.chosen(&issuer)?)?,
            None => issued(self.default_issuer()?)?,
        };
        Ok(HostCertificate {
            choice: Some(choice),
        })
    }

    pub async fn until_found<T: Send + 'static>(
        &self,
        found: impl FnMut(&virtax_cluster::state::State) -> Option<Result<T, Status>>,
    ) -> Result<T, Status> {
        self.cluster
            .repository()
            .until(found)
            .await
            .unwrap_or_else(|| {
                Err(Status::unavailable(
                    "this node no longer follows the cluster",
                ))
            })
    }
}

#[tonic::async_trait]
impl Service for Api {
    async fn create(&self, request: Request<CreateRequest>) -> Result<Response<Host>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        crate::limits::pointed(request.to.as_ref().map(|to| to.port))?;
        crate::limits::from(request.from.as_ref())?;
        crate::limits::blocks(request.from.as_ref())?;
        self.carried()?;
        let mode = request.mode.map_or(Mode::Http, |mode| {
            Mode::try_from(mode).unwrap_or(Mode::Http)
        });
        let certificate = match (mode, request.certificate) {
            (Mode::Pass, Some(_)) => return Err(refused(&Unneeded { host: None })),
            (Mode::Pass, None) => None,
            (_, choice) => Some(self.shown(choice)?),
        };
        self.propose(Change::CreateHost(CreateHost {
            id: new_id(Kind::Host)?,
            made: Some(now()),
            hostname: request.hostname,
            mode: mode as i32,
            to: request.to,
            certificate,
            from: request.from,
            proxy_protocol: request.proxy_protocol,
            described: request.described,
            wakes: request.wakes,
        }))
        .await
        .map(Response::new)
    }

    async fn get(&self, request: Request<GetRequest>) -> Result<Response<Host>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.state()
            .table::<virtax_cluster::state::Hosts>()
            .get(&request.host)
            .cloned()
            .map(Response::new)
            .ok_or_else(|| refused(&NoSuchHost { host: request.host }))
    }

    async fn list(&self, request: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        let state = self.state();
        let table = state.table::<virtax_cluster::state::Hosts>();
        let hosts: Vec<&virtax_cluster::proto::Host> =
            match (&request.machine, &request.certificate) {
                (Some(machine), _) => table
                    .by_in_order::<virtax_cluster::state::HostByMachine>(
                        machine.clone()..=machine.clone(),
                    )
                    .collect(),
                (None, Some(certificate)) => table
                    .by_in_order::<virtax_cluster::state::HostByCertificate>(
                        certificate.clone()..=certificate.clone(),
                    )
                    .collect(),
                (None, None) => table.in_order().collect(),
            };
        let hosts = state.in_taken_order::<virtax_cluster::state::Hosts>(hosts.into_iter());
        Ok(Response::new(ListAnswer {
            hosts: hosts
                .into_iter()
                .filter(|&host| {
                    request.machine.as_ref().is_none_or(|machine| {
                        host.to.as_ref().is_some_and(|to| to.machine == *machine)
                    })
                })
                .filter(|&host| {
                    request
                        .certificate
                        .as_ref()
                        .is_none_or(|certificate| host.certificate.as_ref() == Some(certificate))
                })
                .filter(|host| matches(*host, request.matching.as_ref()))
                .cloned()
                .collect(),
        }))
    }

    async fn update(&self, request: Request<UpdateRequest>) -> Result<Response<Host>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::UpdateHost(UpdateHost {
            host: request.host,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn point(&self, request: Request<PointRequest>) -> Result<Response<Host>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        crate::limits::pointed(request.to.as_ref().map(|to| to.port))?;
        self.propose(Change::PointHost(PointHost {
            host: request.host,
            to: request.to,
        }))
        .await
        .map(Response::new)
    }

    async fn certify(&self, request: Request<CertifyRequest>) -> Result<Response<Host>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        let certificate = self.shown(request.certificate)?;
        self.propose(Change::CertifyHost(CertifyHost {
            host: request.host,
            certificate: Some(certificate),
        }))
        .await
        .map(Response::new)
    }

    async fn allow(&self, request: Request<AllowRequest>) -> Result<Response<Host>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        crate::limits::from(request.from.as_ref())?;
        crate::limits::blocks(request.from.as_ref())?;
        self.propose(Change::AllowHost(AllowHost {
            host: request.host,
            from: request.from,
        }))
        .await
        .map(Response::new)
    }

    async fn proxy_protocol(
        &self,
        request: Request<ProxyProtocolRequest>,
    ) -> Result<Response<Host>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose(Change::ProxyHost(ProxyHost {
            host: request.host,
            on: request.on,
        }))
        .await
        .map(Response::new)
    }

    async fn ready(&self, request: Request<ReadyRequest>) -> Result<Response<Host>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.until_found(|state| {
            match state
                .table::<virtax_cluster::state::Hosts>()
                .get(&request.host)
            {
                None => Some(Err(refused(&NoSuchHost {
                    host: request.host.clone(),
                }))),
                Some(host) if host.ready => Some(Ok(host.clone())),
                Some(_) => None,
            }
        })
        .await
        .map(Response::new)
    }

    async fn remove(
        &self,
        request: Request<RemoveRequest>,
    ) -> Result<Response<RemoveAnswer>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.propose::<Removed>(Change::RemoveHost(RemoveHost { host: request.host }))
            .await
            .map(|removed| {
                Response::new(RemoveAnswer {
                    removed: removed.removed,
                })
            })
    }
}
