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

    pub fn control(&mut self) -> Result<&mut Control, Failure> {
        let control = match self.control.take() {
            Some(control) => control,
            None => {
                let name = api::api()?;
                let proof = api::proof(&name)?;
                reach(&name, Some(proof))?
            }
        };
        Ok(self.control.insert(control))
    }

    #[expect(dead_code, reason = "vx login calls it")]
    pub fn unproven(&self, api: &str) -> Result<Control, Failure> {
        reach(api, None)
    }
}

fn reach(api: &str, proof: Option<String>) -> Result<Control, Failure> {
    let client = virtax_client::Client::new(api)
        .map_err(|unreachable| Failure::unavailable(unreachable.to_string()).detail("api", api))?;
    drop(proof);
    Ok(client.reach())
}
