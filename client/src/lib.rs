use tonic::transport::{Channel, Endpoint};
use virtax_control_api::control_client::ControlClient;

pub use virtax_control_api as api;

#[derive(Debug, thiserror::Error)]
#[error("not a name the control API can be reached at: {0}")]
pub struct Unreachable(String);

#[derive(Clone)]
pub struct Client {
    node: ControlClient<Channel>,
}

impl Client {
    pub fn new(api: &str) -> Result<Self, Unreachable> {
        let uri = format!("http://{api}:{}", virtax_control_api::PORT);
        let channel = Endpoint::from_shared(uri.clone())
            .map_err(|_| Unreachable(uri))?
            .connect_lazy();
        Ok(Self {
            node: ControlClient::new(channel),
        })
    }

    pub fn reach(&self) -> ControlClient<Channel> {
        self.node.clone()
    }
}
