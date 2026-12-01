use crate::Ran;
use crate::cx::Cx;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum HostService {
    #[command(about = "not yet")]
    Unbuilt,
}

impl HostService {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        match self {
            Self::Unbuilt => Ok(0),
        }
    }
}

#[derive(Subcommand)]
pub enum GuestService {
    #[command(about = "not yet")]
    Unbuilt,
}

impl GuestService {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        match self {
            Self::Unbuilt => Ok(0),
        }
    }
}
