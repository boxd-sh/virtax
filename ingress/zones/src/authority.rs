use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};

use hickory_proto::ProtoError;
use hickory_proto::rr::rdata::{A, AAAA, CNAME, MX, NS, SOA, TXT};
use hickory_proto::rr::{LowerName, Name, RData, Record, RecordType};
use sha2::{Digest, Sha256};

use crate::{DnsName, DnsRecord, HostName, RecordKind, Zone};

const REFRESH: i32 = 3600;
const RETRY: i32 = 600;
const EXPIRE: i32 = 1_209_600;
/// How long a resolver may keep a zone's "no such name" (or "no such kind"): the SOA's minimum and the TTL of
/// the SOA a negative answer carries, whichever a resolver takes.
const NEGATIVE_TTL: u32 = 5;
const SOA_TTL: u32 = 300;
const NS_TTL: u32 = 3600;
const TXT_STRING: usize = 255;
const HOSTMASTER: &str = "hostmaster";

pub struct Authority {
    zones: Vec<Served>,
}

pub struct Served {
    apex: LowerName,
    delegated: bool,
    negative: Record,
    nodes: HashMap<LowerName, Node>,
    wildcards: HashMap<LowerName, Node>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Owner {
    Exact(LowerName),
    Wildcard { under: LowerName },
}

#[derive(Clone)]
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
    Outside { name: HostName, zone: DnsName },
    #[error("{name} has no values")]
    Empty { name: HostName },
}

impl Authority {
    /// The authority for `zones`. `listener` names the name server of a zone
    /// that names none (the ingress node's own listener); without one, such a
    /// zone's own name stands for it. `keyed` orders each name's records as
    /// the rules from the fifth do.
    pub fn new(zones: &[Zone], listener: Option<&DnsName>, keyed: bool) -> Self {
        let mut zones: Vec<Served> = zones
            .iter()
            .filter_map(|zone| match Served::new(zone, listener, keyed) {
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

    /// Whether it answers for no zone at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.zones.is_empty()
    }
}

impl Served {
    fn new(zone: &Zone, listener: Option<&DnsName>, keyed: bool) -> Result<Self, Unservable> {
        let domain = fqdn(&zone.domain)?;
        let apex = LowerName::new(&domain);
        let servers = match (zone.name_servers.as_slice(), listener) {
            ([], Some(listener)) => std::slice::from_ref(listener),
            ([], None) => std::slice::from_ref(&zone.domain),
            (servers, _) => servers,
        };
        let soa = Record::from_rdata(
            domain.clone(),
            SOA_TTL,
            RData::SOA(SOA::new(
                fqdn(&servers[0])?,
                Name::from_ascii(HOSTMASTER)
                    .and_then(|label| label.append_domain(&domain))
                    .map_err(|source| Unservable::Name {
                        name: zone.domain.to_string(),
                        source,
                    })?,
                serial(zone, servers),
                REFRESH,
                RETRY,
                EXPIRE,
                NEGATIVE_TTL,
            )),
        );
        let mut negative = soa.clone();
        negative.ttl = NEGATIVE_TTL;
        let mut found: HashMap<Owner, Vec<Record>> = HashMap::new();
        let mut at_apex = vec![soa.clone()];
        for server in servers {
            at_apex.push(Record::from_rdata(
                domain.clone(),
                NS_TTL,
                RData::NS(NS(fqdn(server)?)),
            ));
        }
        found.insert(Owner::Exact(apex.clone()), at_apex);
        for record in &zone.records {
            match records(zone, record) {
                Ok((owner, served)) => found.entry(owner).or_default().extend(served),
                Err(error) => {
                    tracing::warn!(zone = %zone.id, error = %error, "not answering with a record");
                }
            }
        }
        let mut nodes = HashMap::new();
        let mut wildcards = HashMap::new();
        let mut above = Vec::new();
        for (owner, mut records) in found {
            if keyed {
                records.sort_by_cached_key(record_key);
            }
            match owner {
                Owner::Exact(name) => {
                    above.push(name.base_name());
                    let node = node(&name, name == apex, records);
                    nodes.insert(name, node);
                }
                Owner::Wildcard { under } => {
                    // A wildcard is never the zone's own name, even one
                    // straight under it: its alias is answered.
                    let node = node(&under, false, records);
                    above.push(under.clone());
                    wildcards.insert(under, node);
                }
            }
        }
        for mut name in above {
            while apex.zone_of(&name) && !nodes.contains_key(&name) {
                nodes.insert(name.clone(), Node::Data(Vec::new()));
                name = name.base_name();
            }
        }
        Ok(Self {
            apex,
            delegated: zone.delegated,
            negative,
            nodes,
            wildcards,
        })
    }

    /// Whether the zone above hands this zone to the cluster.
    #[must_use]
    pub const fn delegated(&self) -> bool {
        self.delegated
    }

    /// The SOA a negative answer carries in its authority section.
    pub fn negative(&self) -> &Record {
        &self.negative
    }

    pub fn node(&self, name: &LowerName) -> Option<Node> {
        let exact = self.nodes.get(name);
        match exact {
            Some(Node::Data(records)) if records.is_empty() => {}
            Some(node) => return Some(node.clone()),
            None => {}
        }
        self.wildcards
            .get(&name.base_name())
            .map(|wildcard| wildcard.owned_by(name))
            .or_else(|| exact.cloned())
    }
}

impl Node {
    fn owned_by(&self, name: &LowerName) -> Self {
        let owner = Name::from(name);
        let owned = |record: &Record| {
            let mut record = record.clone();
            record.name = owner.clone();
            record
        };
        match self {
            Self::Alias { record, target } => Self::Alias {
                record: Box::new(owned(record)),
                target: target.clone(),
            },
            Self::Data(records) => Self::Data(records.iter().map(owned).collect()),
        }
    }
}

/// A record's key among those of its name: its kind, then its value as a
/// zone file writes it.
fn record_key(record: &Record) -> (u16, String) {
    (u16::from(record.record_type()), record.data.to_string())
}

/// What a name answers with; `top` when it is the zone's own name, where
/// an alias is not answered.
fn node(name: &LowerName, top: bool, mut records: Vec<Record>) -> Node {
    let alias = records
        .iter()
        .position(|record| record.record_type() == RecordType::CNAME);
    match alias {
        Some(_) if top => {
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

fn records(zone: &Zone, record: &DnsRecord) -> Result<(Owner, Vec<Record>), Unservable> {
    let (owner, name) = match &record.name {
        HostName::Exact(name) if name.is_within(&zone.domain) => {
            let name = fqdn(name)?;
            (Owner::Exact(LowerName::new(&name)), name)
        }
        HostName::Wildcard(under) if under.is_within(&zone.domain) => {
            let name =
                Name::from_ascii(format!("*.{under}.")).map_err(|source| Unservable::Name {
                    name: record.name.to_string(),
                    source,
                })?;
            let under = LowerName::new(&fqdn(under)?);
            (Owner::Wildcard { under }, name)
        }
        HostName::Exact(_) | HostName::Wildcard(_) => {
            return Err(Unservable::Outside {
                name: record.name.clone(),
                zone: zone.domain.clone(),
            });
        }
    };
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
    Ok((owner, served))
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

fn serial(zone: &Zone, servers: &[DnsName]) -> u32 {
    let mut records: Vec<(String, &DnsRecord)> = zone
        .records
        .iter()
        .map(|record| (record.name.to_string(), record))
        .collect();
    records.sort_by(|(one_name, one), (other_name, other)| {
        (
            one_name,
            u16::from(record_type(one.kind)),
            &one.values,
            one.ttl,
        )
            .cmp(&(
                other_name,
                u16::from(record_type(other.kind)),
                &other.values,
                other.ttl,
            ))
    });
    let mut hash = Sha256::new();
    hash.update(zone.domain.as_str());
    hash.update([0]);
    for server in servers {
        hash.update(server.as_str());
        hash.update([0]);
    }
    for (name, record) in records {
        hash.update([1]);
        hash.update(name.as_str());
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
