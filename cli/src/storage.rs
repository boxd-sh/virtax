use crate::Ran;
use crate::cx::Cx;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum Disk {
    #[command(about = "not yet")]
    Unbuilt,
}

impl Disk {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        match self {
            Self::Unbuilt => Ok(0),
        }
    }
}

#[derive(Subcommand)]
pub enum Point {
    #[command(about = "not yet")]
    Unbuilt,
}

impl Point {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        match self {
            Self::Unbuilt => Ok(0),
        }
    }
}

#[derive(Subcommand)]
pub enum Network {
    #[command(about = "not yet")]
    Unbuilt,
}

impl Network {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        match self {
            Self::Unbuilt => Ok(0),
        }
    }
}
