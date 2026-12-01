use crate::Ran;
use crate::cx::Cx;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum Node {
    #[command(about = "not yet")]
    Unbuilt,
}

impl Node {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        match self {
            Self::Unbuilt => Ok(0),
        }
    }
}

#[derive(Subcommand)]
pub enum Cluster {
    #[command(about = "not yet")]
    Unbuilt,
}

impl Cluster {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        match self {
            Self::Unbuilt => Ok(0),
        }
    }
}
