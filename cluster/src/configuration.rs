use std::collections::BTreeMap;
use std::fmt;
use std::net::{IpAddr, Ipv6Addr};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::node::{Control, NodeAddress, NodeName};

macro_rules! name {
    ($($name:ident),* $(,)?) => {$(
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<String> for $name {
            fn from(name: String) -> Self {
                Self(name)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    )*};
}

name!(
    RangeName,
    AddressBlock,
    OutsideAddress,
    DnsName,
    ServiceName,
    MachineAddress,
    ImageName,
    IssuerName,
    Pem,
    StoreId,
    SecretName,
);

macro_rules! hidden {
    ($($name:ident),* $(,)?) => {$(
        #[derive(Clone, PartialEq, Eq, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn expose(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "(..)"))
            }
        }
    )*};
}

hidden!(SecretKey, NodeKey, ClientSecret);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(transparent)]
pub struct Seconds(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RangeUse {
    Ports,
    Hosts,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RangeConfig {
    pub name: RangeName,
    pub r#use: RangeUse,
    pub blocks: Vec<AddressBlock>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretRef {
    pub store: StoreId,
    pub name: SecretName,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Variable {
    Text(String),
    Secret(SecretRef),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostService {
    pub name: ServiceName,
    pub at: MachineAddress,
    pub image: ImageName,
    pub command: Option<Vec<String>>,
    #[serde(default)]
    pub args: Vec<String>,
    pub config: Option<serde_json::Value>,
    #[serde(default)]
    pub variables: BTreeMap<String, Variable>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Hook {
    BeforeCapture,
    AfterStartFromPoint,
    AfterWake,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestService {
    pub name: ServiceName,
    pub image: ImageName,
    pub command: Vec<String>,
    pub hooks: Vec<Hook>,
    pub keeps: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    pub issuer: String,
    pub client: String,
    pub secret: Option<ClientSecret>,
    pub console: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ca {
    pub name: IssuerName,
    pub certificate: Pem,
    pub key: Pem,
    pub days: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub key_id: String,
    pub key: Pem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
pub enum Challenge {
    #[serde(rename = "http-01")]
    Http01,
    #[serde(rename = "dns-01")]
    Dns01,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Acme {
    pub name: IssuerName,
    pub directory: String,
    pub email: Option<String>,
    pub account: Option<Account>,
    pub challenge: Challenge,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Issuer {
    Ca(Ca),
    Acme(Acme),
}

impl Issuer {
    pub fn name(&self) -> &IssuerName {
        match self {
            Self::Ca(Ca { name, .. }) | Self::Acme(Acme { name, .. }) => name,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Common {
    pub controls: Vec<Control>,
    #[serde(default)]
    pub ranges: Vec<RangeConfig>,
    #[serde(default = "machine_addresses")]
    pub addresses: AddressBlock,
    pub kek: Option<SecretKey>,
    pub node_key: Option<NodeKey>,
    #[serde(default)]
    pub name_servers: Vec<String>,
    pub api: Option<OwnName>,
    pub console: Option<OwnName>,
    #[serde(default)]
    pub host_services: Vec<HostService>,
    #[serde(default)]
    pub guest_services: Vec<GuestService>,
    pub sign_in: Option<Provider>,
    #[serde(default = "thirty_days")]
    pub sessions_last: Seconds,
    #[serde(default)]
    pub issuers: Vec<Issuer>,
    pub default_issuer: Option<IssuerName>,
    #[serde(default = "thirty_seconds")]
    pub dead_after: Seconds,
    #[serde(default = "an_hour")]
    pub left_behind: Seconds,
}

fn thirty_days() -> Seconds {
    Seconds(30 * 24 * 60 * 60)
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnName {
    pub hostname: String,
    pub issuer: Option<IssuerName>,
    #[serde(default)]
    pub from: Vec<String>,
}

fn thirty_seconds() -> Seconds {
    Seconds(30)
}

fn an_hour() -> Seconds {
    Seconds(60 * 60)
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dns {
    pub address: OutsideAddress,
    pub name: DnsName,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IngressConfig {
    pub addresses: Vec<AddressBlock>,
    pub dns: Option<Dns>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerConfig {
    #[serde(default = "two")]
    pub spare: u32,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self { spare: two() }
    }
}

fn two() -> u32 {
    2
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Own {
    pub name: NodeName,
    pub at: NodeAddress,
    #[serde(default = "everywhere")]
    pub listen: IpAddr,
    #[serde(default)]
    pub addresses: Vec<AddressBlock>,
    pub dns: Option<Dns>,
    pub spare: Option<u32>,
    #[serde(default = "kept_in")]
    pub keep: PathBuf,
}

fn machine_addresses() -> AddressBlock {
    AddressBlock::from("10.64.0.0/10".to_owned())
}

fn kept_in() -> PathBuf {
    PathBuf::from("/var/lib/virtax")
}

impl Own {
    pub fn ingress(&self) -> IngressConfig {
        IngressConfig {
            addresses: self.addresses.clone(),
            dns: self.dns.clone(),
        }
    }

    pub fn worker(&self) -> WorkerConfig {
        self.spare
            .map_or_else(WorkerConfig::default, |spare| WorkerConfig { spare })
    }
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
            ranges = []
            kek = "kek"
            node_key = "node"

            [own]
            name = "worker-0"
            at = "10.0.0.2"
            "#,
        )
        .unwrap();
        assert_eq!(configuration.common.controls.len(), 1);
        assert_eq!(configuration.common.dead_after, Seconds(30));
        assert_eq!(configuration.own.name.as_str(), "worker-0");
        assert_eq!(configuration.own.listen, everywhere());
        assert_eq!(configuration.own.worker().spare, 2);
        assert!(configuration.own.ingress().addresses.is_empty());
    }

    #[test]
    fn reads_every_part_of_the_common_configuration() {
        let configuration: Configuration = toml::from_str(
            r#"
            [common]
            controls = [{ name = "ctl-0", at = "10.0.0.1" }]
            ranges = [
                { name = "public", use = "ports", blocks = ["203.0.113.0/28"] },
                { name = "web", use = "hosts", blocks = ["203.0.113.16"] },
            ]
            kek = "kek"
            node_key = "node"
            name_servers = ["1.1.1.1"]
            sign_in = { issuer = "https://accounts.google.com", client = "c", console = "https://console" }
            sessions_last = 3600
            default_issuer = "le"
            dead_after = 10
            left_behind = 60

            [[common.host_services]]
            name = "meta"
            at = "169.254.169.254"
            image = "meta:1"
            config = { a = [1, 2] }
            variables = { TOKEN = { store = "s", name = "token" }, MODE = "on" }

            [[common.guest_services]]
            name = "agent"
            image = "agent:1"
            command = ["/agent"]
            hooks = ["before-capture", "after-wake"]

            [[common.issuers]]
            kind = "acme"
            name = "le"
            directory = "https://acme"
            challenge = "dns-01"
            account = { key_id = "k", key = "pem" }

            [[common.issuers]]
            kind = "ca"
            name = "own"
            certificate = "pem"
            key = "pem"

            [own]
            name = "ingress-0"
            at = "10.0.0.3"
            listen = "10.0.0.3"
            addresses = ["203.0.113.0/28"]
            dns = { address = "203.0.113.1", name = "ns1.example.com" }
            "#,
        )
        .unwrap();
        let common = &configuration.common;
        assert_eq!(common.ranges[1].r#use, RangeUse::Hosts);
        assert_eq!(common.issuers.len(), 2);
        assert_eq!(common.issuers[1].name().as_str(), "own");
        assert_eq!(
            common.host_services[0].variables["MODE"],
            Variable::Text("on".to_owned())
        );
        assert!(matches!(
            common.host_services[0].variables["TOKEN"],
            Variable::Secret(_)
        ));
        assert_eq!(
            common.guest_services[0].hooks,
            [Hook::BeforeCapture, Hook::AfterWake]
        );
        assert_eq!(common.sessions_last, Seconds(3600));
        assert!(configuration.own.ingress().dns.is_some());
    }

    #[test]
    fn refuses_fields_it_does_not_know() {
        let read = toml::from_str::<Configuration>(
            r#"
            [common]
            controls = []
            ranges = []
            kek = "kek"
            node_key = "node"
            leader = "ctl-0"

            [own]
            name = "worker-0"
            at = "10.0.0.2"
            "#,
        );
        assert!(read.is_err());
    }

    #[test]
    fn refuses_an_issuer_with_a_field_it_does_not_know() {
        let read = toml::from_str::<Configuration>(
            r#"
            [common]
            controls = []
            ranges = []
            kek = "kek"
            node_key = "node"
            issuers = [{ kind = "ca", name = "own", certificate = "c", key = "k", color = "red" }]

            [own]
            name = "worker-0"
            at = "10.0.0.2"
            "#,
        );
        assert!(read.is_err());
    }

    #[test]
    fn hides_the_keys() {
        let key: SecretKey = toml::Value::String("kek".to_owned()).try_into().unwrap();
        assert_eq!(format!("{key:?}"), "SecretKey(..)");
    }
}
