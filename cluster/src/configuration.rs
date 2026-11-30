use std::net::{IpAddr, Ipv6Addr};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::node::{Control, NodeAddress, NodeName};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Common {
    pub controls: Vec<Control>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Own {
    pub name: NodeName,
    pub at: NodeAddress,
    #[serde(default = "everywhere")]
    pub listen: IpAddr,
}

fn everywhere() -> IpAddr {
    IpAddr::V6(Ipv6Addr::UNSPECIFIED)
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configuration {
    pub common: Common,
    pub own: Own,
}

#[derive(Debug, thiserror::Error)]
pub enum Unreadable {
    #[error("cannot read {}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot parse {}", path.display())]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
}

impl Configuration {
    pub fn load(path: &Path) -> Result<Self, Unreadable> {
        let text = std::fs::read_to_string(path).map_err(|source| Unreadable::Read {
            path: path.to_owned(),
            source,
        })?;
        toml::from_str(&text).map_err(|source| Unreadable::Parse {
            path: path.to_owned(),
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_common_part_and_the_own_part() {
        let configuration: Configuration = toml::from_str(
            r#"
            [common]
            controls = [{ name = "ctl-0", at = "10.0.0.1" }]

            [own]
            name = "worker-0"
            at = "10.0.0.2"
            "#,
        )
        .unwrap();
        assert_eq!(configuration.common.controls.len(), 1);
        assert_eq!(configuration.own.name.as_str(), "worker-0");
        assert_eq!(configuration.own.listen, everywhere());
    }

    #[test]
    fn refuses_fields_it_does_not_know() {
        let read = toml::from_str::<Configuration>(
            r#"
            [common]
            controls = []
            leader = "ctl-0"

            [own]
            name = "worker-0"
            at = "10.0.0.2"
            "#,
        );
        assert!(read.is_err());
    }
}
