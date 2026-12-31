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

const HTTPS: &str = "https://";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct OutsideApi(String);

#[derive(Debug, thiserror::Error)]
#[error("{name:?} is not https:// and a name in DNS, written without a port or a path")]
pub struct InvalidOutsideApi {
    name: String,
}

impl OutsideApi {
    pub fn host(&self) -> &str {
        &self.0
    }
}

impl FromStr for OutsideApi {
    type Err = InvalidOutsideApi;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        name.strip_prefix(HTTPS)
            .map(|host| host.strip_suffix('/').unwrap_or(host))
            .filter(|host| host.parse::<IpAddr>().is_err() && is_dns_name(host))
            .map(|host| Self(host.to_owned()))
            .ok_or_else(|| InvalidOutsideApi {
                name: name.to_owned(),
            })
    }
}

impl fmt::Display for OutsideApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{HTTPS}{}", self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Api {
    Own(ApiName),
    Outside(OutsideApi),
}

#[derive(Debug, thiserror::Error)]
pub enum InvalidApi {
    #[error(transparent)]
    Own(#[from] InvalidApiName),
    #[error(transparent)]
    Outside(#[from] InvalidOutsideApi),
}

impl FromStr for Api {
    type Err = InvalidApi;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        if name.starts_with(HTTPS) {
            Ok(Self::Outside(name.parse()?))
        } else {
            Ok(Self::Own(name.parse()?))
        }
    }
}

impl fmt::Display for Api {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Own(name) => name.fmt(f),
            Self::Outside(outside) => outside.fmt(f),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_and_a_name_is_the_outside_and_anything_else_the_clusters_own() {
        assert_eq!(
            "api.example.com".parse::<Api>().unwrap(),
            Api::Own("api.example.com".parse().unwrap())
        );
        assert_eq!(
            "10.0.63.10".parse::<Api>().unwrap(),
            Api::Own("10.0.63.10".parse().unwrap())
        );
        let outside = "https://api.example.com".parse::<Api>().unwrap();
        assert_eq!(
            outside,
            Api::Outside(OutsideApi("api.example.com".to_owned()))
        );
        assert_eq!(outside.to_string(), "https://api.example.com");
        assert_eq!(
            "https://api.example.com/"
                .parse::<Api>()
                .unwrap()
                .to_string(),
            "https://api.example.com"
        );
    }

    #[test]
    fn the_outside_is_a_name_without_a_port_a_path_or_an_address() {
        for wrong in [
            "https://",
            "https://api.example.com:443",
            "https://api.example.com/v1",
            "https://10.0.0.1",
            "https://[::1]",
            "http://api.example.com",
            "HTTPS://api.example.com",
        ] {
            assert!(wrong.parse::<Api>().is_err(), "{wrong}");
        }
    }
}
