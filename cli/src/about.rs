use std::collections::{BTreeMap, HashMap};

use virtax_machine::proto as model;

use crate::words::{Describe, Filter, Ports, Redescribe, SecretRef};

fn labels(words: &[(String, String)]) -> HashMap<String, String> {
    words.iter().cloned().collect()
}

pub fn described(flags: &Describe) -> model::Described {
    model::Described {
        name: flags.name.clone(),
        labels: (!flags.label.is_empty()).then(|| model::Labels {
            labels: labels(&flags.label),
        }),
        tags: (!flags.tag.is_empty()).then(|| model::Tags {
            tags: flags.tag.clone(),
        }),
    }
}

pub fn redescribed(flags: &Redescribe) -> model::Described {
    let mut described = described(&flags.describe);
    if flags.no_labels {
        described.labels = Some(model::Labels::default());
    }
    if flags.no_tags {
        described.tags = Some(model::Tags::default());
    }
    described
}

pub fn matching(flags: &Filter) -> model::Matching {
    model::Matching {
        name: flags.name.clone(),
        labels: labels(&flags.label),
        tags: flags.tag.clone(),
    }
}

pub fn blocks(words: Vec<String>) -> Option<model::AddressBlocks> {
    (!words.is_empty()).then_some(model::AddressBlocks { blocks: words })
}

pub fn port_or_range(ports: Ports) -> model::PortOrRange {
    use model::port_or_range::PortOrRange as Either;
    model::PortOrRange {
        port_or_range: Some(match ports {
            Ports::One(port) => Either::Port(u32::from(port)),
            Ports::Span(from, to) => Either::Ports(model::PortRange {
                from: u32::from(from),
                to: u32::from(to),
            }),
        }),
    }
}

pub fn secret_ref(secret: &SecretRef) -> model::SecretRef {
    model::SecretRef {
        store: secret.store.clone(),
        name: secret.name.clone(),
    }
}

pub fn secret_word(secret: Option<&model::SecretRef>) -> SecretRef {
    secret.map_or_else(
        || SecretRef {
            store: String::new(),
            name: String::new(),
        },
        |secret| SecretRef {
            store: secret.store.clone(),
            name: secret.name.clone(),
        },
    )
}

pub fn sorted(labels: &HashMap<String, String>) -> BTreeMap<String, String> {
    labels
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

pub fn named(name: &str) -> Option<String> {
    (!name.is_empty()).then(|| name.to_owned())
}

pub fn port(number: u32) -> u16 {
    u16::try_from(number).unwrap_or(u16::MAX)
}
