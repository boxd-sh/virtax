use hickory_proto::op::ResponseCode;
use hickory_proto::rr::rdata::{MX, NS};
use hickory_proto::rr::{LowerName, RData, Record, RecordType};

use super::zones::{Authority, Node};

const CHAIN: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Refused,
    Authoritative(Found),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub code: ResponseCode,
    pub answers: Vec<Record>,
    pub authorities: Vec<Record>,
    pub additionals: Vec<Record>,
}

pub fn answer(authority: &Authority, asked: &LowerName, kind: RecordType) -> Answer {
    let Some(mut zone) = authority.zone(asked) else {
        return Answer::Refused;
    };
    let mut found = Found {
        code: ResponseCode::NoError,
        answers: Vec::new(),
        authorities: Vec::new(),
        additionals: Vec::new(),
    };
    let mut name = asked.clone();
    let mut seen = vec![name.clone()];
    loop {
        match zone.node(&name) {
            None => {
                found.code = ResponseCode::NXDomain;
                found.authorities.push(zone.negative().clone());
                break;
            }
            Some(Node::Alias { record, target }) => {
                found.answers.push(*record);
                if kind == RecordType::CNAME || seen.contains(&target) || seen.len() > CHAIN {
                    break;
                }
                let Some(next) = authority.zone(&target) else {
                    break;
                };
                seen.push(target.clone());
                zone = next;
                name = target;
            }
            Some(Node::Data(records)) => {
                let chosen = chosen(&records, kind);
                match chosen.as_slice() {
                    [] => found.authorities.push(zone.negative().clone()),
                    _ => {
                        found.additionals.extend(
                            chosen
                                .iter()
                                .filter_map(beside)
                                .flat_map(|target| addresses(authority, &target)),
                        );
                        found.answers.extend(chosen);
                    }
                }
                break;
            }
        }
    }
    Answer::Authoritative(found)
}

fn chosen(records: &[Record], kind: RecordType) -> Vec<Record> {
    let kind = match kind {
        RecordType::ANY => match records.first() {
            Some(first) => first.record_type(),
            None => return Vec::new(),
        },
        kind => kind,
    };
    records
        .iter()
        .filter(|record| record.record_type() == kind)
        .cloned()
        .collect()
}

fn beside(record: &Record) -> Option<LowerName> {
    match &record.data {
        RData::NS(NS(target))
        | RData::MX(MX {
            exchange: target, ..
        }) => Some(LowerName::new(target)),
        _ => None,
    }
}

fn addresses(authority: &Authority, name: &LowerName) -> Vec<Record> {
    let Some(Node::Data(records)) = authority.zone(name).and_then(|zone| zone.node(name)) else {
        return Vec::new();
    };
    records
        .into_iter()
        .filter(|record| matches!(record.record_type(), RecordType::A | RecordType::AAAA))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{DnsName, View};
    use hickory_proto::rr::Name;

    const VIEW: &str = r#"
        [[zones]]
        id = "z1"
        domain = "example.test"
        name-servers = ["ns1.example.test", "ns2.example.test"]
        records = [
            { name = "example.test", kind = "a", values = ["198.51.100.1"], ttl = 300 },
            { name = "example.test", kind = "mx", values = ["10 mail.example.test"], ttl = 300 },
            { name = "example.test", kind = "caa", values = ['0 issue "letsencrypt.org"'], ttl = 300 },
            { name = "ns1.example.test", kind = "a", values = ["198.51.100.8"], ttl = 300 },
            { name = "mail.example.test", kind = "a", values = ["198.51.100.2"], ttl = 300 },
            { name = "app.example.test", kind = "a", values = ["198.51.100.3", "198.51.100.4"], ttl = 60 },
            { name = "app.example.test", kind = "aaaa", values = ["2001:db8::3"], ttl = 60 },
            { name = "www.example.test", kind = "cname", values = ["app.example.test"], ttl = 60 },
            { name = "away.example.test", kind = "cname", values = ["elsewhere.invalid"], ttl = 60 },
            { name = "gone.example.test", kind = "cname", values = ["nothing.example.test"], ttl = 60 },
            { name = "loop.example.test", kind = "cname", values = ["loop.example.test"], ttl = 60 },
            { name = "_acme-challenge.deep.example.test", kind = "txt", values = ["token-1", "token-2"], ttl = 60 },
            { name = "*.preview.example.test", kind = "a", values = ["198.51.100.20"], ttl = 60 },
            { name = "exact.preview.example.test", kind = "a", values = ["198.51.100.21"], ttl = 60 },
            { name = "_acme-challenge.proven.preview.example.test", kind = "txt", values = ["token-3"], ttl = 60 },
            { name = "*.alias.example.test", kind = "cname", values = ["app.example.test"], ttl = 60 },
        ]

        [[zones]]
        id = "z2"
        domain = "other.test"
        name-servers = []
    "#;

    fn authority() -> Authority {
        let view: View = toml::from_str(VIEW).unwrap();
        Authority::new(&view, &"ns.cluster.test".parse::<DnsName>().unwrap())
    }

    fn ask(name: &str, kind: RecordType) -> Answer {
        answer(
            &authority(),
            &LowerName::new(&Name::from_ascii(name).unwrap()),
            kind,
        )
    }

    fn found(answer: Answer) -> Found {
        match answer {
            Answer::Authoritative(found) => found,
            Answer::Refused => panic!("refused"),
        }
    }

    fn kinds(records: &[Record]) -> Vec<RecordType> {
        records.iter().map(Record::record_type).collect()
    }

    #[test]
    fn answers_the_addresses_of_a_name() {
        let found = found(ask("App.Example.Test.", RecordType::A));
        assert_eq!(found.code, ResponseCode::NoError);
        let addresses: Vec<String> = found
            .answers
            .iter()
            .map(|record| record.data.to_string())
            .collect();
        assert_eq!(addresses, vec!["198.51.100.3", "198.51.100.4"]);
        assert_eq!(found.answers[0].ttl, 60);
        assert!(found.authorities.is_empty());
    }

    #[test]
    fn a_name_without_the_kind_asked_for_has_no_data_and_the_soa() {
        let found = found(ask("mail.example.test.", RecordType::TXT));
        assert_eq!(found.code, ResponseCode::NoError);
        assert!(found.answers.is_empty());
        assert_eq!(kinds(&found.authorities), vec![RecordType::SOA]);
    }

    #[test]
    fn a_name_that_is_not_there_does_not_exist() {
        let found = found(ask("nope.example.test.", RecordType::A));
        assert_eq!(found.code, ResponseCode::NXDomain);
        assert_eq!(kinds(&found.authorities), vec![RecordType::SOA]);
    }

    #[test]
    fn a_negative_answer_is_kept_by_resolvers_for_five_seconds_at_most() {
        for found in [
            found(ask("nope.example.test.", RecordType::A)),
            found(ask("mail.example.test.", RecordType::TXT)),
        ] {
            let [soa] = found.authorities.as_slice() else {
                panic!("one soa in the authority section");
            };
            let RData::SOA(data) = &soa.data else {
                panic!("not an soa");
            };
            assert_eq!(soa.ttl, 5);
            assert_eq!(data.minimum, 5);
        }
        let apex = found(ask("example.test.", RecordType::SOA));
        assert_eq!(apex.answers[0].ttl, 300, "the zone's own soa keeps its ttl");
    }

    #[test]
    fn a_name_with_names_under_it_exists() {
        let found = found(ask("deep.example.test.", RecordType::A));
        assert_eq!(found.code, ResponseCode::NoError);
        assert!(found.answers.is_empty());
        let proof = self::found(ask("_acme-challenge.deep.example.test.", RecordType::TXT));
        assert_eq!(
            kinds(&proof.answers),
            vec![RecordType::TXT, RecordType::TXT]
        );
    }

    #[test]
    fn a_name_outside_every_zone_is_refused() {
        assert_eq!(ask("example.com.", RecordType::A), Answer::Refused);
        assert_eq!(ask("test.", RecordType::A), Answer::Refused);
        assert_eq!(ask(".", RecordType::NS), Answer::Refused);
    }

    #[test]
    fn the_top_of_a_zone_has_its_name_servers_and_soa() {
        let ns = found(ask("example.test.", RecordType::NS));
        assert_eq!(kinds(&ns.answers), vec![RecordType::NS, RecordType::NS]);
        assert_eq!(kinds(&ns.additionals), vec![RecordType::A]);
        let soa = found(ask("example.test.", RecordType::SOA));
        let RData::SOA(soa) = &soa.answers[0].data else {
            panic!("not an soa");
        };
        assert_eq!(soa.mname.to_string(), "ns1.example.test.");
        assert_eq!(soa.rname.to_string(), "hostmaster.example.test.");
        let empty = found(ask("other.test.", RecordType::SOA));
        let RData::SOA(empty) = &empty.answers[0].data else {
            panic!("not an soa");
        };
        assert_eq!(empty.mname.to_string(), "ns.cluster.test.");
    }

    #[test]
    fn a_zone_without_name_servers_names_the_listener() {
        let ns = found(ask("other.test.", RecordType::NS));
        assert_eq!(ns.code, ResponseCode::NoError);
        let named: Vec<String> = ns
            .answers
            .iter()
            .map(|record| record.data.to_string())
            .collect();
        assert_eq!(named, vec!["ns.cluster.test."]);
    }

    #[test]
    fn the_serial_follows_the_records() {
        let serial = |view: &str| {
            let view: View = toml::from_str(view).unwrap();
            let authority = Authority::new(&view, &"ns.cluster.test".parse::<DnsName>().unwrap());
            let found = found(answer(
                &authority,
                &LowerName::new(&Name::from_ascii("example.test.").unwrap()),
                RecordType::SOA,
            ));
            match &found.answers[0].data {
                RData::SOA(soa) => soa.serial,
                _ => panic!("not an soa"),
            }
        };
        assert_eq!(serial(VIEW), serial(VIEW));
        assert_ne!(
            serial(VIEW),
            serial(&VIEW.replace("198.51.100.3", "198.51.100.9"))
        );
    }

    #[test]
    fn an_alias_is_answered_for_any_kind_and_followed_in_the_zones() {
        let found = found(ask("www.example.test.", RecordType::A));
        assert_eq!(found.code, ResponseCode::NoError);
        assert_eq!(
            kinds(&found.answers),
            vec![RecordType::CNAME, RecordType::A, RecordType::A]
        );
        let alias = self::found(ask("www.example.test.", RecordType::CNAME));
        assert_eq!(kinds(&alias.answers), vec![RecordType::CNAME]);
        let away = self::found(ask("away.example.test.", RecordType::A));
        assert_eq!(kinds(&away.answers), vec![RecordType::CNAME]);
        assert!(away.authorities.is_empty());
        let gone = self::found(ask("gone.example.test.", RecordType::A));
        assert_eq!(gone.code, ResponseCode::NXDomain);
        assert_eq!(kinds(&gone.answers), vec![RecordType::CNAME]);
        let looped = self::found(ask("loop.example.test.", RecordType::A));
        assert_eq!(kinds(&looped.answers), vec![RecordType::CNAME]);
    }

    #[test]
    fn mail_and_caa_are_written_as_in_a_zone_file() {
        let mail = found(ask("example.test.", RecordType::MX));
        assert_eq!(mail.answers[0].data.to_string(), "10 mail.example.test.");
        assert_eq!(kinds(&mail.additionals), vec![RecordType::A]);
        let caa = found(ask("example.test.", RecordType::CAA));
        assert_eq!(kinds(&caa.answers), vec![RecordType::CAA]);
    }

    #[test]
    fn any_is_answered_with_one_kind() {
        let found = found(ask("app.example.test.", RecordType::ANY));
        assert_eq!(kinds(&found.answers), vec![RecordType::A, RecordType::A]);
    }

    #[test]
    fn a_record_that_cannot_be_served_is_left_out() {
        let view = VIEW.replace("\"198.51.100.2\"", "\"not an address\"");
        let view: View = toml::from_str(&view).unwrap();
        let authority = Authority::new(&view, &"ns.cluster.test".parse::<DnsName>().unwrap());
        let mail = answer(
            &authority,
            &LowerName::new(&Name::from_ascii("mail.example.test.").unwrap()),
            RecordType::A,
        );
        assert!(matches!(
            mail,
            Answer::Authoritative(Found {
                code: ResponseCode::NXDomain,
                ..
            })
        ));
        let app = answer(
            &authority,
            &LowerName::new(&Name::from_ascii("app.example.test.").unwrap()),
            RecordType::A,
        );
        assert!(matches!(
            app,
            Answer::Authoritative(Found {
                code: ResponseCode::NoError,
                ..
            })
        ));
    }

    fn addresses(found: &Found) -> Vec<(String, String)> {
        found
            .answers
            .iter()
            .map(|record| (record.name.to_string(), record.data.to_string()))
            .collect()
    }

    /// The records of one name, set out of the order of their keys: below
    /// rules 5 answered in the order they were set, from rules 5 (a keyed
    /// view) in the order of their keys.
    #[test]
    fn from_rules_5_the_records_of_one_name_are_answered_in_the_order_of_their_keys() {
        let set = |keyed: bool| -> Vec<String> {
            let view: View = toml::from_str(&format!(
                r#"
                keyed = {keyed}
                [[zones]]
                id = "z1"
                domain = "example.test"
                name-servers = ["ns1.example.test"]
                records = [
                    {{ name = "two.example.test", kind = "a", values = ["198.51.100.9"], ttl = 60 }},
                    {{ name = "two.example.test", kind = "a", values = ["198.51.100.1"], ttl = 60 }},
                ]
                "#
            ))
            .unwrap();
            let authority = Authority::new(&view, &"ns.cluster.test".parse::<DnsName>().unwrap());
            let answered = found(answer(
                &authority,
                &LowerName::new(&Name::from_ascii("two.example.test.").unwrap()),
                RecordType::A,
            ));
            answered
                .answers
                .iter()
                .map(|record| record.data.to_string())
                .collect()
        };
        assert_eq!(set(false), ["198.51.100.9", "198.51.100.1"]);
        assert_eq!(set(true), ["198.51.100.1", "198.51.100.9"]);
    }

    #[test]
    fn a_wildcard_answers_for_names_one_level_under_it_with_none_of_their_own() {
        let covered = found(ask("Any.preview.example.test.", RecordType::A));
        assert_eq!(covered.code, ResponseCode::NoError);
        assert_eq!(
            addresses(&covered),
            vec![(
                "any.preview.example.test.".to_owned(),
                "198.51.100.20".to_owned()
            )]
        );
        let exact = found(ask("exact.preview.example.test.", RecordType::A));
        assert_eq!(
            addresses(&exact),
            vec![(
                "exact.preview.example.test.".to_owned(),
                "198.51.100.21".to_owned()
            )]
        );
        let proven = found(ask("proven.preview.example.test.", RecordType::A));
        assert_eq!(
            addresses(&proven),
            vec![(
                "proven.preview.example.test.".to_owned(),
                "198.51.100.20".to_owned()
            )]
        );
        let other = found(ask("any.preview.example.test.", RecordType::TXT));
        assert_eq!(other.code, ResponseCode::NoError);
        assert!(other.answers.is_empty());
        assert_eq!(kinds(&other.authorities), vec![RecordType::SOA]);
    }

    #[test]
    fn a_wildcard_covers_neither_its_own_name_nor_deeper_names() {
        let deeper = found(ask("a.b.preview.example.test.", RecordType::A));
        assert_eq!(deeper.code, ResponseCode::NXDomain);
        let itself = found(ask("preview.example.test.", RecordType::A));
        assert_eq!(itself.code, ResponseCode::NoError);
        assert!(itself.answers.is_empty());
    }

    /// A wildcard one level under a zone's own name is not the zone's own
    /// name: an alias there is served, and followed, for every name under
    /// the zone that has nothing of its own.
    #[test]
    fn a_wildcard_alias_under_the_top_of_a_zone_is_served() {
        let view: View = toml::from_str(
            r#"
            [[zones]]
            id = "z1"
            domain = "w.test"
            name-servers = []
            records = [
                { name = "*.w.test", kind = "cname", values = ["target.w.test"], ttl = 60 },
                { name = "target.w.test", kind = "a", values = ["198.51.100.9"], ttl = 60 },
                { name = "own.w.test", kind = "a", values = ["198.51.100.10"], ttl = 60 },
            ]
            "#,
        )
        .unwrap();
        let authority = Authority::new(&view, &"ns.cluster.test".parse::<DnsName>().unwrap());
        let asked = |name: &str| {
            found(answer(
                &authority,
                &LowerName::new(&Name::from_ascii(name).unwrap()),
                RecordType::A,
            ))
        };
        let missing = asked("missing.w.test.");
        assert_eq!(missing.code, ResponseCode::NoError);
        assert_eq!(
            addresses(&missing),
            vec![
                ("missing.w.test.".to_owned(), "target.w.test.".to_owned()),
                ("target.w.test.".to_owned(), "198.51.100.9".to_owned()),
            ]
        );
        assert_eq!(
            addresses(&asked("own.w.test.")),
            vec![("own.w.test.".to_owned(), "198.51.100.10".to_owned())],
            "a name with its own records keeps them"
        );
    }

    #[test]
    fn a_wildcard_alias_is_followed() {
        let aliased = found(ask("q.alias.example.test.", RecordType::A));
        assert_eq!(
            addresses(&aliased),
            vec![
                (
                    "q.alias.example.test.".to_owned(),
                    "app.example.test.".to_owned()
                ),
                ("app.example.test.".to_owned(), "198.51.100.3".to_owned()),
                ("app.example.test.".to_owned(), "198.51.100.4".to_owned()),
            ]
        );
    }
}
