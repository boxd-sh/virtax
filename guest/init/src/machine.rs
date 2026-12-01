use std::sync::{Arc, Mutex, PoisonError};

use virtax_init_proto::init::init_server::{Init, InitServer};

use crate::handoff::Handoff;

pub struct Machine {
    known: Mutex<Handoff>,
}

impl Machine {
    pub fn resume(handoff: Handoff) -> Arc<Self> {
        Arc::new(Self {
            known: Mutex::new(handoff),
        })
    }

    pub fn service(self: &Arc<Self>) -> InitServer<Service> {
        InitServer::new(Service)
    }

    pub async fn hand_off(&self) -> Handoff {
        self.known
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

pub struct Service;

#[tonic::async_trait]
impl Init for Service {}
