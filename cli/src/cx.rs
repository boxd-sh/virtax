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
        if self.control.is_none() {
            let name = api::api()?;
            let proof = api::proof(&name)?;
            let client = virtax_client::Client::new(&name).map_err(|unreachable| {
                Failure::unavailable(unreachable.to_string()).detail("api", name.clone())
            })?;
            let _ = proof;
            self.control = Some(client.reach());
        }
        self.control
            .as_mut()
            .ok_or_else(|| Failure::unavailable("the API cannot be reached"))
    }
}
