use crate::Ran;
use crate::cx::Cx;
use clap::Args;

#[derive(Args)]
pub struct Completion {}

impl Completion {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Ok(0)
    }
}

pub fn complete() {}
