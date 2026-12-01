use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ApiName(String);

#[derive(Debug, thiserror::Error)]
#[error("{name:?} is not a name in DNS or an IP address, written without a port")]
pub struct InvalidApiName {
    name: String,
}

impl ApiName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ApiName {
    type Err = InvalidApiName;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        (name.parse::<IpAddr>().is_ok() || is_dns_name(name))
            .then(|| Self(name.to_owned()))
            .ok_or_else(|| InvalidApiName {
                name: name.to_owned(),
            })
    }
}

fn is_dns_name(name: &str) -> bool {
    let name = name.strip_suffix('.').unwrap_or(name);
    (1..=253).contains(&name.len()) && name.split('.').all(is_label)
}

fn is_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

impl fmt::Display for ApiName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
