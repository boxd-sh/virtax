use tonic::{Request, Response, Status};
use virtax_cluster::configuration::{self, Hook, Variable};
use virtax_cluster::proto::{
    self, GuestService, HostService, NoSuchGuestService, NoSuchHostService, host_service,
};
use virtax_control_api::guest_service::guest_service_server::GuestService as Guests;
use virtax_control_api::host_service::host_service_server::HostService as Hosts;
use virtax_control_api::{guest_service, host_service as hosts};
use virtax_machine::proto::SecretRef;

use crate::api::Api;
use crate::failure::refused;

fn host_service(service: &configuration::HostService) -> HostService {
    HostService {
        name: service.name.to_string(),
        at: service.at.to_string(),
        image: service.image.to_string(),
        command: service.command.clone().unwrap_or_default(),
        args: service.args.clone(),
        config: service.config.as_ref().map(ToString::to_string),
        variables: service
            .variables
            .iter()
            .map(|(name, variable)| {
                let value = match variable {
                    Variable::Text(text) => host_service::variable::Value::Text(text.clone()),
                    Variable::Secret(secret) => host_service::variable::Value::Secret(SecretRef {
                        store: secret.store.to_string(),
                        name: secret.name.to_string(),
                    }),
                };
                (name.clone(), host_service::Variable { value: Some(value) })
            })
            .collect(),
    }
}

fn hook(hook: Hook) -> proto::Hook {
    match hook {
        Hook::BeforeCapture => proto::Hook::BeforeCapture,
        Hook::AfterStartFromPoint => proto::Hook::AfterStartFromPoint,
        Hook::AfterWake => proto::Hook::AfterWake,
    }
}

fn guest_service(service: &configuration::GuestService) -> GuestService {
    GuestService {
        name: service.name.to_string(),
        image: service.image.to_string(),
        command: service.command.clone(),
        hooks: service
            .hooks
            .iter()
            .map(|each| hook(*each) as i32)
            .collect(),
        keeps: service.keeps.clone(),
    }
}

#[tonic::async_trait]
impl Hosts for Api {
    async fn get(
        &self,
        request: Request<hosts::GetRequest>,
    ) -> Result<Response<HostService>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.cluster
            .common()
            .host_services
            .iter()
            .find(|service| service.name.as_str() == request.service)
            .map(|service| Response::new(host_service(service)))
            .ok_or_else(|| {
                refused(&NoSuchHostService {
                    service: request.service,
                })
            })
    }

    async fn list(
        &self,
        _: Request<hosts::ListRequest>,
    ) -> Result<Response<hosts::ListAnswer>, Status> {
        Ok(Response::new(hosts::ListAnswer {
            host_services: self
                .cluster
                .common()
                .host_services
                .iter()
                .map(host_service)
                .collect(),
        }))
    }
}

#[tonic::async_trait]
impl Guests for Api {
    async fn get(
        &self,
        request: Request<guest_service::GetRequest>,
    ) -> Result<Response<GuestService>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        self.cluster
            .common()
            .guest_services
            .iter()
            .find(|service| service.name.as_str() == request.service)
            .map(|service| Response::new(guest_service(service)))
            .ok_or_else(|| {
                refused(&NoSuchGuestService {
                    service: request.service,
                })
            })
    }

    async fn list(
        &self,
        _: Request<guest_service::ListRequest>,
    ) -> Result<Response<guest_service::ListAnswer>, Status> {
        Ok(Response::new(guest_service::ListAnswer {
            guest_services: self
                .cluster
                .common()
                .guest_services
                .iter()
                .map(guest_service)
                .collect(),
        }))
    }
}

impl Api {
    pub fn known_services<'a>(
        &self,
        services: impl IntoIterator<Item = &'a virtax_machine::proto::UsesService>,
    ) -> Result<(), Status> {
        let common = self.cluster.common();
        for wanted in services {
            if !common
                .guest_services
                .iter()
                .any(|service| service.name.as_str() == wanted.service)
            {
                return Err(refused(&NoSuchGuestService {
                    service: wanted.service.clone(),
                }));
            }
        }
        Ok(())
    }
}
