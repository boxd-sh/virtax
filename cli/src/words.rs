use clap::Args;

#[derive(Args, Clone, Debug, Default)]
pub struct Describe {
    #[arg(
        long,
        help = "what to call it; any number of things may have the same name"
    )]
    pub name: Option<String>,
    #[arg(long, value_parser = pair, help = "a label, key=value; give it once for each label")]
    pub label: Vec<(String, String)>,
    #[arg(long, help = "a tag; give it once for each tag")]
    pub tag: Vec<String>,
}

#[derive(Args, Clone, Debug, Default)]
pub struct Redescribe {
    #[command(flatten)]
    pub describe: Describe,
    #[arg(long, help = "take every label away")]
    pub no_labels: bool,
    #[arg(long, help = "take every tag away")]
    pub no_tags: bool,
}

#[derive(Args, Clone, Debug, Default)]
pub struct Filter {
    #[arg(long, help = "only those with this very name")]
    pub name: Option<String>,
    #[arg(long, value_parser = pair, help = "only those with this label, key=value; give it once for each label, and each must match")]
    pub label: Vec<(String, String)>,
    #[arg(
        long,
        help = "only those with this tag; give it once for each tag, and each must match"
    )]
    pub tag: Vec<String>,
}

pub fn pair(word: &str) -> Result<(String, String), String> {
    word.split_once('=')
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .ok_or_else(|| format!("'{word}' is not key=value"))
}

#[derive(Args, Clone, Debug, Default)]
pub struct Inner {
    #[arg(long, value_parser = pair, help = "a variable, NAME=VALUE; give it once for each variable")]
    pub env: Vec<(String, String)>,
    #[arg(long, value_parser = pair, help = "a variable whose value is a secret's, NAME=STORE/SECRET; give it once for each variable")]
    pub env_secret: Vec<(String, String)>,
    #[arg(
        long,
        help = "every secret of a store as a variable of the secret's name; give it once for each store"
    )]
    pub env_from: Vec<String>,
    #[arg(long, value_parser = pair, help = "a secret as a file inside the machine, PATH=STORE/SECRET; give it once for each file")]
    pub file: Vec<(String, String)>,
}

#[derive(Args, Clone, Debug, Default)]
pub struct Services {
    #[arg(long, value_parser = pair, help = "a guest service's config, SERVICE=JSON; give it once for each service that takes one")]
    pub config: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretRef {
    pub store: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortTarget {
    pub machine: String,
    pub net: String,
    pub port: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostTarget {
    pub machine: String,
    pub port: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ports {
    One(u16),
    Span(u16, u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Allow,
    Deny,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Tcp,
    Udp,
    Icmp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub action: Action,
    pub block: String,
    pub protocol: Option<Protocol>,
    pub ports: Vec<Ports>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockDevice {
    pub name: String,
    pub disk: String,
    pub mount_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetDevice {
    pub name: String,
    pub network: String,
    pub address: Option<String>,
}

fn unbuilt<T>(word: &str) -> Result<T, String> {
    Err(format!("'{word}' cannot be read yet"))
}

pub fn size(word: &str) -> Result<u64, String> {
    unbuilt(word)
}

pub fn span(word: &str) -> Result<u64, String> {
    unbuilt(word)
}

pub fn time(word: &str) -> Result<jiff::Timestamp, String> {
    unbuilt(word)
}

pub fn secret(word: &str) -> Result<SecretRef, String> {
    unbuilt(word)
}

pub fn port_target(word: &str) -> Result<PortTarget, String> {
    unbuilt(word)
}

pub fn host_target(word: &str) -> Result<HostTarget, String> {
    unbuilt(word)
}

pub fn ports(word: &str) -> Result<Ports, String> {
    unbuilt(word)
}

pub fn rule(word: &str) -> Result<Rule, String> {
    unbuilt(word)
}

pub fn block_device(word: &str) -> Result<BlockDevice, String> {
    unbuilt(word)
}

pub fn net_device(word: &str) -> Result<NetDevice, String> {
    unbuilt(word)
}

pub fn block(word: &str) -> Result<String, String> {
    unbuilt(word)
}

pub fn bits(word: &str) -> Result<u32, String> {
    unbuilt(word)
}
