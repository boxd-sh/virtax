//! The cluster's zones as DNS answers them: the names, the records and the
//! zones the agreed state holds, and the authority that answers a question
//! for a name under one of them. The ingress nodes' DNS listeners answer the
//! outside from it, and each worker its machines, from the same records, so
//! that the two agree.

use std::fmt;

use serde::{Deserialize, Serialize};
use virtax_cluster::proto;

mod answer;
mod authority;

pub use answer::{Answer, Found, answer};
pub use authority::{Authority, Node, Served, record_type};

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct DnsName(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a name in DNS: {0}")]
pub struct NotAName(String);

impl DnsName {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn parent(&self) -> Option<DnsName> {
        self.0
            .split_once('.')
            .map(|(_, parent)| DnsName(parent.to_owned()))
    }

    pub fn is_within(&self, zone: &DnsName) -> bool {
        self == zone
            || self
                .0
                .strip_suffix(zone.as_str())
                .is_some_and(|label| label.ends_with('.'))
    }
}

impl std::str::FromStr for DnsName {
    type Err = NotAName;

    fn from_str(text: &str) -> Result<Self, NotAName> {
        let name = text.strip_suffix('.').unwrap_or(text).to_ascii_lowercase();
        let fine = !name.is_empty()
            && name.len() <= 253
            && name.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && label
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
            });
        fine.then_some(Self(name))
            .ok_or_else(|| NotAName(text.to_owned()))
    }
}

impl TryFrom<String> for DnsName {
    type Error = NotAName;

    fn try_from(text: String) -> Result<Self, NotAName> {
        text.parse()
    }
}

impl From<DnsName> for String {
    fn from(name: DnsName) -> Self {
        name.0
    }
}

impl fmt::Display for DnsName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub enum HostName {
    Exact(DnsName),
    Wildcard(DnsName),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cover {
    Exact,
    Wildcard,
}

impl HostName {
    pub fn covers(&self, name: &DnsName) -> Option<Cover> {
        match self {
            Self::Exact(exact) => (exact == name).then_some(Cover::Exact),
            Self::Wildcard(under) => {
                (name.parent().as_ref() == Some(under)).then_some(Cover::Wildcard)
            }
        }
    }
}

impl TryFrom<String> for HostName {
    type Error = NotAName;

    fn try_from(text: String) -> Result<Self, NotAName> {
        match text.strip_prefix("*.") {
            Some(under) => under.parse().map(Self::Wildcard),
            None => text.parse().map(Self::Exact),
        }
    }
}

impl From<HostName> for String {
    fn from(name: HostName) -> Self {
        name.to_string()
    }
}

impl fmt::Display for HostName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exact(name) => write!(f, "{name}"),
            Self::Wildcard(under) => write!(f, "*.{under}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordKind {
    A,
    Aaaa,
    Cname,
    Txt,
    Mx,
    Caa,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DnsRecord {
    pub name: HostName,
    pub kind: RecordKind,
    pub values: Vec<String>,
    pub ttl: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Zone {
    pub id: String,
    pub domain: DnsName,
    pub name_servers: Vec<DnsName>,
    /// Whether the zone above hands this zone to the cluster.
    #[serde(default)]
    pub delegated: bool,
    #[serde(default)]
    pub records: Vec<DnsRecord>,
}

impl Zone {
    /// The zone as the agreed state holds it, or why it cannot be served.
    pub fn from_proto(zone: &proto::Zone) -> Result<Self, String> {
        Ok(Self {
            id: zone.id.clone(),
            domain: zone
                .domain
                .parse::<DnsName>()
                .map_err(|error| error.to_string())?,
            name_servers: zone
                .name_servers
                .iter()
                .map(|name| name.parse::<DnsName>().map_err(|error| error.to_string()))
                .collect::<Result<_, _>>()?,
            delegated: zone.delegated,
            records: zone
                .records
                .iter()
                .map(|record| {
                    Ok(DnsRecord {
                        name: HostName::try_from(record.name.clone())
                            .map_err(|error| error.to_string())?,
                        kind: match record.kind() {
                            proto::RecordKind::A => RecordKind::A,
                            proto::RecordKind::Aaaa => RecordKind::Aaaa,
                            proto::RecordKind::Cname => RecordKind::Cname,
                            proto::RecordKind::Txt => RecordKind::Txt,
                            proto::RecordKind::Mx => RecordKind::Mx,
                            proto::RecordKind::Caa => RecordKind::Caa,
                        },
                        values: record.values.clone(),
                        ttl: u32::try_from(record.ttl).unwrap_or(u32::MAX),
                    })
                })
                .collect::<Result<_, String>>()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zone as the agreed state holds it is read whole: its name, its name
    /// servers, whether it is handed to the cluster, and each record; one
    /// whose name is no name in DNS is not read at all.
    #[test]
    fn a_zone_of_the_agreed_state_is_read_with_whether_it_is_handed_over() {
        let held = proto::Zone {
            id: "z1".into(),
            domain: "Cluster.Test.".into(),
            name_servers: vec!["ns1.cluster.test".into()],
            delegated: true,
            records: vec![proto::DnsRecord {
                name: "*.app.cluster.test".into(),
                kind: proto::RecordKind::Txt.into(),
                values: vec!["hello".into()],
                ttl: 60,
                ..Default::default()
            }],
            ..Default::default()
        };
        let zone = Zone::from_proto(&held).expect("read");
        assert_eq!(zone.domain.as_str(), "cluster.test");
        assert!(zone.delegated);
        assert_eq!(zone.name_servers.len(), 1);
        assert_eq!(zone.records.len(), 1);
        assert_eq!(zone.records[0].kind, RecordKind::Txt);
        assert_eq!(zone.records[0].name.to_string(), "*.app.cluster.test");
        let not_handed = Zone::from_proto(&proto::Zone {
            delegated: false,
            ..held.clone()
        })
        .expect("read");
        assert!(!not_handed.delegated);
        assert!(
            Zone::from_proto(&proto::Zone {
                domain: "no such..name".into(),
                ..held
            })
            .is_err()
        );
    }
}
