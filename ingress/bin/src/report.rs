use std::time::Duration;

use tokio_util::sync::CancellationToken;
use tonic::codegen::http::uri::PathAndQuery;
use tonic::transport::Channel;
use virtax_cluster::{Control, NodeName, ports};

use crate::configuration::IngressConfig;

pub const EVERY: Duration = Duration::from_secs(10);

#[derive(Clone, PartialEq, prost::Message)]
pub struct HereRequest {
    #[prost(string, tag = "1")]
    pub from: String,
    #[prost(message, optional, tag = "2")]
    pub config: Option<Config>,
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct Config {
    #[prost(string, repeated, tag = "1")]
    pub addresses: Vec<String>,
    #[prost(message, optional, tag = "2")]
    pub dns: Option<Dns>,
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct Dns {
    #[prost(string, tag = "1")]
    pub address: String,
    #[prost(string, tag = "2")]
    pub name: String,
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct HereAnswer {}

impl HereRequest {
    pub fn new(from: &NodeName, config: &IngressConfig) -> Self {
        Self {
            from: from.to_string(),
            config: Some(Config {
                addresses: config.addresses.iter().map(ToString::to_string).collect(),
                dns: config.dns.as_ref().map(|dns| Dns {
                    address: dns.address.to_string(),
                    name: dns.name.to_string(),
                }),
            }),
        }
    }
}

pub async fn report(
    from: NodeName,
    config: IngressConfig,
    controls: Vec<Control>,
    stop: CancellationToken,
) {
    let request = HereRequest::new(&from, &config);
    let channels: Vec<(Control, Channel)> = controls
        .into_iter()
        .filter_map(|control| {
            match virtax_program::tcp_channel(control.at.as_str(), ports::NODES) {
                Ok(channel) => Some((control, channel)),
                Err(error) => {
                    tracing::warn!(control = %control.name, %error, "cannot reach a control node");
                    None
                }
            }
        })
        .collect();
    let mut ticks = tokio::time::interval(EVERY);
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            _ = ticks.tick() => {}
        }
        for (control, channel) in &channels {
            if let Err(status) = here(channel.clone(), request.clone()).await {
                tracing::debug!(control = %control.name, %status, "the control node did not take the report");
            }
        }
    }
}

async fn here(channel: Channel, request: HereRequest) -> Result<HereAnswer, tonic::Status> {
    let mut client = tonic::client::Grpc::new(channel);
    client
        .ready()
        .await
        .map_err(|error| tonic::Status::unavailable(error.to_string()))?;
    client
        .unary(
            tonic::Request::new(request),
            PathAndQuery::from_static("/virtax.cluster.Nodes/Here"),
            tonic_prost::ProstCodec::default(),
        )
        .await
        .map(tonic::Response::into_inner)
}
