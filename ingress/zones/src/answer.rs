use hickory_proto::op::ResponseCode;
use hickory_proto::rr::rdata::{MX, NS};
use hickory_proto::rr::{LowerName, RData, Record, RecordType};

use crate::authority::{Authority, Node};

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
