use std::time::Duration;

use tokio_util::sync::CancellationToken;
use virtax_cluster::proto::nodes_client::NodesClient;
use virtax_cluster::proto::{Dns, HereRequest, IngressConfig as Config};
use virtax_cluster::{Control, NodeName, ports};

use crate::configuration::IngressConfig;

pub const EVERY: Duration = Duration::from_secs(10);

pub fn here(from: &NodeName, config: &IngressConfig) -> HereRequest {
    HereRequest {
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

pub async fn report(
    from: NodeName,
    config: IngressConfig,
    controls: Vec<Control>,
    stop: CancellationToken,
) {
    let request = here(&from, &config);
    let clients: Vec<(Control, NodesClient<_>)> = controls
        .into_iter()
        .filter_map(|control| {
            match virtax_program::tcp_channel(control.at.as_str(), ports::NODES) {
                Ok(channel) => Some((control, NodesClient::new(channel))),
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
        for (control, client) in &clients {
            if let Err(status) = client.clone().here(request.clone()).await {
                tracing::debug!(control = %control.name, %status, "the control node did not take the report");
            }
        }
    }
}
