use virtax_client::{ApiName, Proof};

use crate::api;
use crate::failure::Failure;
use crate::out::Out;

pub type Control = virtax_client::Services;

pub struct Cx {
    pub out: Out,
    control: Option<Control>,
}

impl Cx {
    pub fn new(out: Out) -> Self {
        Self { out, control: None }
    }

    pub async fn control(&mut self) -> Result<&mut Control, Failure> {
        let control = match self.control.take() {
            Some(control) => control,
            None => {
                let name = api::api()?;
                let proof = api::proof(&name)?;
                reach(&name, Some(proof)).await?
            }
        };
        Ok(self.control.insert(control))
    }

    pub async fn unproven(&self, api: &ApiName) -> Result<Control, Failure> {
        reach(api, None).await
    }
}

async fn reach(api: &ApiName, proof: Option<Proof>) -> Result<Control, Failure> {
    virtax_client::reach(api, proof)
        .await
        .map_err(|unreachable| {
            Failure::unavailable(unreachable.to_string()).detail("api", api.as_str())
        })
}
