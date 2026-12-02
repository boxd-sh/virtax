use std::collections::BTreeMap;

use crate::words::{Action, HostTarget, PortTarget, Ports, Protocol, Rule, SecretRef};

const SIZE_UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
const SPAN_UNITS: [(u64, char); 4] = [(86_400, 'd'), (3600, 'h'), (60, 'm'), (1, 's')];

pub fn bytes(amount: u64) -> String {
    let amount = u128::from(amount);
    let mut power = 0;
    while power + 1 < SIZE_UNITS.len() && amount >= 1u128 << (10 * (power + 1)) {
        power += 1;
    }
    let tenths = |power: usize| {
        let unit = 1u128 << (10 * power);
        (amount * 10 + unit / 2) / unit
    };
    let mut rounded = tenths(power);
    if rounded >= 10_240 && power + 1 < SIZE_UNITS.len() {
        power += 1;
        rounded = tenths(power);
    }
    let unit = SIZE_UNITS[power];
    match rounded % 10 {
        0 => format!("{} {unit}", rounded / 10),
        tenth => format!("{}.{tenth} {unit}", rounded / 10),
    }
}

pub fn processors(count: u64) -> String {
    if count == 1 {
        "1 processor".to_owned()
    } else {
        format!("{count} processors")
    }
}

pub fn span(seconds: u64) -> String {
    let Some(first) = SPAN_UNITS.iter().position(|(unit, _)| seconds >= *unit) else {
        return "0s".to_owned();
    };
    let mut text = String::new();
    let mut left = seconds;
    for (unit, letter) in SPAN_UNITS.iter().skip(first).take(2) {
        let whole = left / unit;
        left %= unit;
        if whole > 0 {
            text.push_str(&format!("{whole}{letter}"));
        }
    }
    text
}

pub fn when(at: jiff::Timestamp) -> String {
    at.strftime("%Y-%m-%d %H:%M:%SZ").to_string()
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

pub fn host_target(to: Option<&HostTarget>) -> String {
    to.map_or_else(
        || "nothing".to_owned(),
        |to| format!("{}:{}", to.machine, to.port),
    )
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
        Egress::Rules(rules) => rules.iter().map(rule).collect::<Vec<_>>().join("; "),
    }
}

pub fn rule(rule: &Rule) -> String {
    let action = match rule.action {
        Action::Allow => "allow",
        Action::Deny => "deny",
    };
    let mut text = format!("{action} {}", rule.block);
    if let Some(protocol) = rule.protocol {
        text.push(' ');
        text.push_str(match protocol {
            Protocol::Tcp => "tcp",
            Protocol::Udp => "udp",
            Protocol::Icmp => "icmp",
        });
    }
    if !rule.ports.is_empty() {
        let ports: Vec<String> = rule.ports.iter().map(|ports| self::ports(*ports)).collect();
        text.push(' ');
        text.push_str(&ports.join(","));
    }
    text
}

pub fn ports(ports: Ports) -> String {
    match ports {
        Ports::One(port) => port.to_string(),
        Ports::Span(first, last) => format!("{first}-{last}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::words;

    #[test]
    fn sizes() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1024), "1 KiB");
        assert_eq!(bytes(512 << 20), "512 MiB");
        assert_eq!(bytes(3 << 29), "1.5 GiB");
        assert_eq!(bytes((1 << 20) - 1), "1 MiB");
        assert_eq!(bytes(20 << 40), "20 TiB");
        assert_eq!(bytes(5000 << 40), "5000 TiB");
        assert_eq!(bytes(u64::MAX), "16777216 TiB");
        assert_eq!(bytes(1126), "1.1 KiB");
    }

    #[test]
    fn spans() {
        assert_eq!(span(0), "0s");
        assert_eq!(span(45), "45s");
        assert_eq!(span(600), "10m");
        assert_eq!(span(5400), "1h30m");
        assert_eq!(span(604_800), "7d");
        assert_eq!(span(90), "1m30s");
        assert_eq!(span(3661), "1h1m");
        assert_eq!(span(86_430), "1d");
        assert_eq!(span(93_784), "1d2h");
    }

    #[test]
    fn times() {
        let at: jiff::Timestamp = "2026-11-30T16:03:12.5+02:00".parse().unwrap();
        assert_eq!(when(at), "2026-11-30 14:03:12Z");
    }

    #[test]
    fn values() {
        assert_eq!(yes(true), "yes");
        assert_eq!(yes(false), "no");
        let labels = BTreeMap::from([
            ("a".to_owned(), "1".to_owned()),
            ("b".to_owned(), String::new()),
        ]);
        assert_eq!(labelled(&labels), ["a=1", "b="]);
        assert_eq!(allowed(&[]), "everyone");
        assert_eq!(
            allowed(&["10.0.0.0/8".into(), "1.2.3.4".into()]),
            "10.0.0.0/8, 1.2.3.4"
        );
    }

    #[test]
    fn rules_as_given() {
        let given = ["allow 10.0.0.0/8 tcp 80,443,8000-8099", "deny 0.0.0.0/0"];
        let rules = given
            .iter()
            .map(|word| words::rule(word).unwrap())
            .collect();
        assert_eq!(
            egress(&Egress::Rules(rules)),
            "allow 10.0.0.0/8 tcp 80,443,8000-8099; deny 0.0.0.0/0"
        );
        assert_eq!(egress(&Egress::Everything), "everything");
        assert_eq!(egress(&Egress::Nothing), "nothing");
    }

    #[test]
    fn processors_are_counted_in_words() {
        assert_eq!(processors(1), "1 processor");
        assert_eq!(processors(2), "2 processors");
        assert_eq!(processors(0), "0 processors");
    }
}

#[cfg(test)]
mod nothing_tests;
