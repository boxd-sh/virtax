use crate::Ran;
use crate::cx::Cx;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum Port {
    #[command(about = "not yet")]
    Unbuilt,
}

impl Port {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        match self {
            Self::Unbuilt => Ok(0),
        }
    }
}

#[derive(Subcommand)]
pub enum Range {
    #[command(about = "not yet")]
    Unbuilt,
}

impl Range {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        match self {
            Self::Unbuilt => Ok(0),
        }
    }
}
