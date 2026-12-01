mod name;
mod proof;
mod route;

use std::io;
use std::net::SocketAddr;

use tonic::service::interceptor::InterceptedService;

pub use name::{ApiName, InvalidApiName};
pub use proof::{Carry, InvalidProof, Proof};
pub use route::Route;
pub use virtax_cluster::proto::Control;
pub use virtax_control_api as api;

pub type Link = InterceptedService<Route, Carry>;

#[derive(Debug, thiserror::Error)]
pub enum Unreachable {
    #[error("{api} cannot be looked up in DNS")]
    Lookup {
        api: ApiName,
        #[source]
        source: io::Error,
    },
    #[error("{api} has no addresses in DNS")]
    NoAddresses { api: ApiName },
}

macro_rules! services {
    ($($service:ident: $module:ident::$client_module:ident::$client:ident),+ $(,)?) => {
        #[derive(Clone, Debug)]
        pub struct Services {
            $(pub $service: api::$module::$client_module::$client<Link>,)+
            route: Route,
        }

        impl Services {
            fn over(route: Route, carry: Carry) -> Self {
                let link = InterceptedService::new(route.clone(), carry);
                Self {
                    $($service: api::$module::$client_module::$client::new(link.clone()),)+
                    route,
                }
            }
        }
    };
}

services! {
    cluster: cluster::cluster_client::ClusterClient,
    network: network::network_client::NetworkClient,
    disk: disk::disk_client::DiskClient,
    machine: machine::machine_client::MachineClient,
    point: point::point_client::PointClient,
    range: range::range_client::RangeClient,
    port: port::port_client::PortClient,
    host: host::host_client::HostClient,
    zone: zone::zone_client::ZoneClient,
    issuer: issuer::issuer_client::IssuerClient,
    certificate: certificate::certificate_client::CertificateClient,
    secret: secret::secret_client::SecretClient,
    access: access::access_client::AccessClient,
    inside: inside::inside_client::InsideClient,
    fs: fs::fs_client::FsClient,
    gateway: gateway::gateway_client::GatewayClient,
    host_service: host_service::host_service_client::HostServiceClient,
    guest_service: guest_service::guest_service_client::GuestServiceClient,
}

impl Services {
    pub fn known(&self) -> &[SocketAddr] {
        self.route.known()
    }

    pub fn leading(&self) -> Option<Control> {
        self.route.leading()
    }
}

pub async fn reach(api: &ApiName, proof: Option<Proof>) -> Result<Services, Unreachable> {
    let found = tokio::net::lookup_host((api.as_str(), api::PORT))
        .await
        .map_err(|source| Unreachable::Lookup {
            api: api.clone(),
            source,
        })?;
    let mut known = Vec::new();
    for at in found {
        if !known.contains(&at) {
            known.push(at);
        }
    }
    if known.is_empty() {
        return Err(Unreachable::NoAddresses { api: api.clone() });
    }
    Ok(reach_addresses(known, proof))
}

#[doc(hidden)]
pub fn reach_addresses(known: Vec<SocketAddr>, proof: Option<Proof>) -> Services {
    let carry = Carry::new(proof);
    Services::over(Route::follow(known, &carry), carry)
}
