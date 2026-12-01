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
                found.authorities.push(zone.soa().clone());
                break;
            }
            Some(Node::Alias { record, target }) => {
                found.answers.push(Record::clone(record));
                if kind == RecordType::CNAME || seen.contains(target) || seen.len() > CHAIN {
                    break;
                }
                let Some(next) = authority.zone(target) else {
                    break;
                };
                seen.push(target.clone());
                zone = next;
                name = target.clone();
            }
            Some(Node::Data(records)) => {
                let chosen = chosen(records, kind);
                match chosen.as_slice() {
                    [] => found.authorities.push(zone.soa().clone()),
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
        .iter()
        .filter(|record| matches!(record.record_type(), RecordType::A | RecordType::AAAA))
        .cloned()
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
}
