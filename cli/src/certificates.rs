use crate::Ran;
use crate::cx::Cx;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum Certificate {
    #[command(about = "not yet")]
    Unbuilt,
}

impl Certificate {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        match self {
            Self::Unbuilt => Ok(0),
        }
    }
}

#[derive(Subcommand)]
pub enum Issuer {
    #[command(about = "not yet")]
    Unbuilt,
}

impl Issuer {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        match self {
            Self::Unbuilt => Ok(0),
        }
    }
}
