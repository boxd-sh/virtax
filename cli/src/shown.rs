use std::collections::BTreeMap;

use crate::words::{HostTarget, PortTarget, Rule, SecretRef};

pub fn bytes(amount: u64) -> String {
    format!("{amount} B")
}

pub fn span(seconds: u64) -> String {
    format!("{seconds}s")
}

pub fn when(at: jiff::Timestamp) -> String {
    at.to_string()
}

pub fn yes(value: bool) -> String {
    if value { "yes" } else { "no" }.to_owned()
}

pub fn labelled(labels: &BTreeMap<String, String>) -> Vec<String> {
    labels
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect()
}

pub fn secret_word(secret: &SecretRef) -> String {
    format!("{}/{}", secret.store, secret.name)
}

pub fn port_target(to: &PortTarget) -> String {
    format!("{}:{}:{}", to.machine, to.net, to.port)
}

pub fn host_target(to: &HostTarget) -> String {
    format!("{}:{}", to.machine, to.port)
}

pub fn address(at: &str, port: u16, protocol: &str) -> String {
    format!("{at}:{port}/{protocol}")
}

pub fn allowed(from: &[String]) -> String {
    if from.is_empty() {
        "everyone".to_owned()
    } else {
        from.join(", ")
    }
}

pub enum Egress {
    Everything,
    Nothing,
    Rules(Vec<Rule>),
}

pub fn egress(rules: &Egress) -> String {
    match rules {
        Egress::Everything => "everything".to_owned(),
        Egress::Nothing => "nothing".to_owned(),
        Egress::Rules(rules) => format!("{} rules", rules.len()),
    }
}
