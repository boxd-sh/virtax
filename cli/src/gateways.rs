use crate::Ran;
use crate::cx::Cx;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum Gateway {
    #[command(about = "not yet")]
    Unbuilt,
}

impl Gateway {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        match self {
            Self::Unbuilt => Ok(0),
        }
    }
}
