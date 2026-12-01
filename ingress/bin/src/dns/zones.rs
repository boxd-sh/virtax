use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};

use hickory_proto::ProtoError;
use hickory_proto::rr::rdata::{A, AAAA, CNAME, MX, NS, SOA, TXT};
use hickory_proto::rr::{LowerName, Name, RData, Record, RecordType};
use sha2::{Digest, Sha256};

use crate::state::{DnsName, DnsRecord, RecordKind, View, Zone};

const REFRESH: i32 = 3600;
const RETRY: i32 = 600;
const EXPIRE: i32 = 1_209_600;
const NEGATIVE_TTL: u32 = 60;
const SOA_TTL: u32 = 300;
const NS_TTL: u32 = 3600;
const TXT_STRING: usize = 255;
const HOSTMASTER: &str = "hostmaster";

pub struct Authority {
    zones: Vec<Served>,
}

pub struct Served {
    apex: LowerName,
    soa: Record,
    nodes: HashMap<LowerName, Node>,
}

pub enum Node {
    Alias {
        record: Box<Record>,
        target: LowerName,
    },
    Data(Vec<Record>),
}

#[derive(Debug, thiserror::Error)]
enum Unservable {
    #[error("{name} is not a name hickory can write")]
    Name {
        name: String,
        #[source]
        source: ProtoError,
    },
    #[error("{value:?} is not the value of a {kind:?} record")]
    Value { kind: RecordKind, value: String },
    #[error("{name} is not in the zone {zone}")]
    Outside { name: DnsName, zone: DnsName },
    #[error("{name} has no values")]
    Empty { name: DnsName },
}

impl Authority {
    pub fn new(view: &View, listener: &DnsName) -> Self {
        let mut zones: Vec<Served> = view
            .zones
            .iter()
            .filter_map(|zone| match Served::new(zone, listener) {
                Ok(served) => Some(served),
                Err(error) => {
                    tracing::warn!(zone = %zone.id, error = %error, "not answering for a zone");
                    None
                }
            })
            .collect();
        zones.sort_by_key(|served| std::cmp::Reverse(served.apex.num_labels()));
        Self { zones }
    }

    pub fn zone(&self, name: &LowerName) -> Option<&Served> {
        self.zones.iter().find(|served| served.apex.zone_of(name))
    }
}

impl Served {
    fn new(zone: &Zone, listener: &DnsName) -> Result<Self, Unservable> {
        let domain = fqdn(&zone.domain)?;
        let apex = LowerName::new(&domain);
        let soa = Record::from_rdata(
            domain.clone(),
            SOA_TTL,
            RData::SOA(SOA::new(
                fqdn(zone.name_servers.first().unwrap_or(listener))?,
                Name::from_ascii(HOSTMASTER)
                    .and_then(|label| label.append_domain(&domain))
                    .map_err(|source| Unservable::Name {
                        name: zone.domain.to_string(),
                        source,
                    })?,
                serial(zone),
                REFRESH,
                RETRY,
                EXPIRE,
                NEGATIVE_TTL,
            )),
        );
        let mut found: HashMap<LowerName, Vec<Record>> = HashMap::new();
        let mut at_apex = vec![soa.clone()];
        for server in &zone.name_servers {
            at_apex.push(Record::from_rdata(
                domain.clone(),
                NS_TTL,
                RData::NS(NS(fqdn(server)?)),
            ));
        }
        found.insert(apex.clone(), at_apex);
        for record in &zone.records {
            match records(zone, record) {
                Ok((name, served)) => found
                    .entry(LowerName::new(&name))
                    .or_default()
                    .extend(served),
                Err(error) => {
                    tracing::warn!(zone = %zone.id, error = %error, "not answering with a record");
                }
            }
        }
        let mut nodes: HashMap<LowerName, Node> = found
            .into_iter()
            .map(|(name, records)| {
                let node = node(&name, &apex, records);
                (name, node)
            })
            .collect();
        let names: Vec<LowerName> = nodes.keys().cloned().collect();
        for name in names {
            let mut above = name.base_name();
            while apex.zone_of(&above) && !nodes.contains_key(&above) {
                nodes.insert(above.clone(), Node::Data(Vec::new()));
                above = above.base_name();
            }
        }
        Ok(Self { apex, soa, nodes })
    }

    pub fn soa(&self) -> &Record {
        &self.soa
    }

    pub fn node(&self, name: &LowerName) -> Option<&Node> {
        self.nodes.get(name)
    }
}

fn node(name: &LowerName, apex: &LowerName, mut records: Vec<Record>) -> Node {
    let alias = records
        .iter()
        .position(|record| record.record_type() == RecordType::CNAME);
    match alias {
        Some(_) if name == apex => {
            tracing::warn!(%name, "not answering with an alias at the top of a zone");
            records.retain(|record| record.record_type() != RecordType::CNAME);
            Node::Data(records)
        }
        Some(at) => {
            let record = records.swap_remove(at);
            if !records.is_empty() {
                tracing::warn!(%name, "an alias hides the other records of its name");
            }
            match &record.data {
                RData::CNAME(CNAME(target)) => Node::Alias {
                    target: LowerName::new(target),
                    record: Box::new(record),
                },
                _ => Node::Data(vec![record]),
            }
        }
        None => Node::Data(records),
    }
}

fn records(zone: &Zone, record: &DnsRecord) -> Result<(Name, Vec<Record>), Unservable> {
    if !record.name.is_within(&zone.domain) {
        return Err(Unservable::Outside {
            name: record.name.clone(),
            zone: zone.domain.clone(),
        });
    }
    let name = fqdn(&record.name)?;
    let values: Vec<RData> = match record.kind {
        RecordKind::Cname => {
            if record.values.len() > 1 {
                tracing::warn!(name = %record.name, "an alias has one value; answering with the first");
            }
            record
                .values
                .first()
                .map(|value| rdata(record.kind, value))
                .transpose()?
                .into_iter()
                .collect()
        }
        _ => record
            .values
            .iter()
            .map(|value| rdata(record.kind, value))
            .collect::<Result<_, _>>()?,
    };
    if values.is_empty() {
        return Err(Unservable::Empty {
            name: record.name.clone(),
        });
    }
    let served = values
        .into_iter()
        .map(|data| Record::from_rdata(name.clone(), record.ttl, data))
        .collect();
    Ok((name, served))
}

fn rdata(kind: RecordKind, value: &str) -> Result<RData, Unservable> {
    let wrong = || Unservable::Value {
        kind,
        value: value.to_owned(),
    };
    match kind {
        RecordKind::A => value
            .parse::<Ipv4Addr>()
            .map(|address| RData::A(A::from(address)))
            .map_err(|_| wrong()),
        RecordKind::Aaaa => value
            .parse::<Ipv6Addr>()
            .map(|address| RData::AAAA(AAAA::from(address)))
            .map_err(|_| wrong()),
        RecordKind::Cname => {
            let target: DnsName = value.parse().map_err(|_| wrong())?;
            Ok(RData::CNAME(CNAME(fqdn(&target)?)))
        }
        RecordKind::Txt => {
            let text = value.as_bytes();
            let strings: Vec<&[u8]> = match text {
                [] => vec![text],
                _ => text.chunks(TXT_STRING).collect(),
            };
            Ok(RData::TXT(TXT::from_bytes(strings)))
        }
        RecordKind::Mx => match RData::try_from_str(RecordType::MX, value) {
            Ok(RData::MX(mail)) => {
                let mut exchange = mail.exchange.clone();
                exchange.set_fqdn(true);
                Ok(RData::MX(MX::new(mail.preference, exchange)))
            }
            _ => Err(wrong()),
        },
        RecordKind::Caa => match RData::try_from_str(RecordType::CAA, value) {
            Ok(caa @ RData::CAA(_)) => Ok(caa),
            _ => Err(wrong()),
        },
    }
}

fn fqdn(name: &DnsName) -> Result<Name, Unservable> {
    Name::from_ascii(format!("{name}.")).map_err(|source| Unservable::Name {
        name: name.to_string(),
        source,
    })
}

pub fn record_type(kind: RecordKind) -> RecordType {
    match kind {
        RecordKind::A => RecordType::A,
        RecordKind::Aaaa => RecordType::AAAA,
        RecordKind::Cname => RecordType::CNAME,
        RecordKind::Txt => RecordType::TXT,
        RecordKind::Mx => RecordType::MX,
        RecordKind::Caa => RecordType::CAA,
    }
}

fn serial(zone: &Zone) -> u32 {
    let mut records: Vec<&DnsRecord> = zone.records.iter().collect();
    records.sort_by(|one, other| {
        (
            &one.name,
            u16::from(record_type(one.kind)),
            &one.values,
            one.ttl,
        )
            .cmp(&(
                &other.name,
                u16::from(record_type(other.kind)),
                &other.values,
                other.ttl,
            ))
    });
    let mut hash = Sha256::new();
    hash.update(zone.domain.as_str());
    hash.update([0]);
    for server in &zone.name_servers {
        hash.update(server.as_str());
        hash.update([0]);
    }
    for record in records {
        hash.update([1]);
        hash.update(record.name.as_str());
        hash.update([0]);
        hash.update(u16::from(record_type(record.kind)).to_be_bytes());
        hash.update(record.ttl.to_be_bytes());
        for value in &record.values {
            hash.update(value.len().to_be_bytes());
            hash.update(value);
        }
    }
    let digest = hash.finalize();
    u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]])
}
