use crate::Ran;
use crate::cx::Cx;
use clap::{Args, Subcommand};

#[derive(Args)]
pub struct Login {}

impl Login {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Ok(0)
    }
}

#[derive(Args)]
pub struct Logout {}

impl Logout {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Ok(0)
    }
}

#[derive(Args)]
pub struct Whoami {}

impl Whoami {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Ok(0)
    }
}

#[derive(Subcommand)]
pub enum Key {
    #[command(about = "not yet")]
    Unbuilt,
}

impl Key {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        match self {
            Self::Unbuilt => Ok(0),
        }
    }
}
