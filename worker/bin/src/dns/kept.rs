//! Outside answers kept by a worker's name service for as long as their own
//! TTL allows, so that a name its machines ask again is answered from the
//! worker and not asked of a name server each time.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use hickory_proto::op::{Message, OpCode, ResponseCode};
use hickory_proto::rr::{DNSClass, LowerName, RData, RecordType};

/// The longest an outside answer is kept, whatever its TTL says.
pub const LONGEST_KEPT: Duration = Duration::from_secs(300);
/// The most outside answers kept at once; the one kept longest ago goes first.
pub const MOST_KEPT: usize = 10_000;

/// What an outside answer is kept under: the question's name, type and class,
/// and what of the question changes the answer a name server gives (whether
/// it speaks EDNS, asks for DNSSEC records, or turns checking off).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    name: LowerName,
    kind: RecordType,
    class: DNSClass,
    edns: bool,
    dnssec_ok: bool,
    checking_disabled: bool,
}

impl Key {
    /// The key of a question that asks one thing; none for any other.
    pub fn of(asked: &Message) -> Option<Self> {
        let (OpCode::Query, [query]) = (asked.metadata.op_code, asked.queries.as_slice()) else {
            return None;
        };
        Some(Self {
            name: LowerName::new(query.name()),
            kind: query.query_type(),
            class: query.query_class(),
            edns: asked.edns.is_some(),
            dnssec_ok: asked
                .edns
                .as_ref()
                .is_some_and(|edns| edns.flags().dnssec_ok),
            checking_disabled: asked.metadata.checking_disabled,
        })
    }
}

struct Entry {
    answer: Vec<u8>,
    kept_at: Instant,
    lasts: Duration,
    order: u64,
}

/// The outside answers kept, by key, and the order they were kept in.
#[derive(Default)]
pub struct Kept {
    entries: HashMap<Key, Entry>,
    order: BTreeMap<u64, Key>,
    next: u64,
}

impl Kept {
    /// The answer kept under `key`, made the answer to `asked` (its id and
    /// its question as it was written, every TTL counted down by the time
    /// kept), while it may still be kept and fits in `limit` bytes.
    pub fn answer(
        &mut self,
        key: &Key,
        asked: &Message,
        limit: usize,
        now: Instant,
    ) -> Option<Vec<u8>> {
        let entry = self.entries.get(key)?;
        let elapsed = now.saturating_duration_since(entry.kept_at);
        if elapsed >= entry.lasts {
            let order = entry.order;
            self.entries.remove(key);
            self.order.remove(&order);
            return None;
        }
        answered(&entry.answer, asked, elapsed).filter(|reply| reply.len() <= limit)
    }

    /// Keeps `answer`, a name server's answer to the question of `key`, for
    /// as long as it may be kept, if at all.
    pub fn keep(&mut self, key: Key, answer: &[u8], now: Instant) {
        let Some(lasts) = lasts(answer).filter(|lasts| !lasts.is_zero()) else {
            return;
        };
        if let Some(old) = self.entries.remove(&key) {
            self.order.remove(&old.order);
        }
        while self.entries.len() >= MOST_KEPT {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            self.entries.remove(&oldest);
        }
        let order = self.next;
        self.next += 1;
        self.order.insert(order, key.clone());
        self.entries.insert(
            key,
            Entry {
                answer: answer.to_vec(),
                kept_at: now,
                lasts,
                order,
            },
        );
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// `answer` made the answer to `asked`: its id, its question as the asker
/// wrote it (the case of each letter included) and whether it asked for
/// recursion, with every TTL less the time it was kept.
pub fn answered(answer: &[u8], asked: &Message, kept: Duration) -> Option<Vec<u8>> {
    let mut reply = Message::from_vec(answer).ok()?;
    reply.metadata.id = asked.metadata.id;
    reply.metadata.recursion_desired = asked.metadata.recursion_desired;
    reply.queries.clone_from(&asked.queries);
    let less = u32::try_from(kept.as_secs()).unwrap_or(u32::MAX);
    for record in reply
        .answers
        .iter_mut()
        .chain(reply.authorities.iter_mut())
        .chain(reply.additionals.iter_mut())
    {
        record.ttl = record.ttl.saturating_sub(less);
    }
    reply.to_vec().ok()
}

/// How long `answer` may be kept: an answer with records and no error, for
/// the shortest TTL among its records; an answer that the name has no such
/// records (NXDOMAIN, or no error and no answer), for the shorter of its
/// SOA's TTL and the SOA's minimum; never one with another code, one cut
/// short, or one that says nothing of how long. At most [`LONGEST_KEPT`].
fn lasts(answer: &[u8]) -> Option<Duration> {
    let message = Message::from_vec(answer).ok()?;
    if message.metadata.truncation {
        return None;
    }
    let seconds = match message.metadata.response_code {
        ResponseCode::NoError if !message.answers.is_empty() => message
            .answers
            .iter()
            .chain(&message.authorities)
            .chain(&message.additionals)
            .map(|record| record.ttl)
            .min()?,
        ResponseCode::NoError | ResponseCode::NXDomain => {
            message
                .authorities
                .iter()
                .find_map(|record| match &record.data {
                    RData::SOA(soa) => Some(record.ttl.min(soa.minimum)),
                    _ => None,
                })?
        }
        _ => return None,
    };
    Some(Duration::from_secs(u64::from(seconds)).min(LONGEST_KEPT))
}

#[cfg(test)]
mod tests {
    use hickory_proto::op::Query;
    use hickory_proto::rr::rdata::{A, SOA};
    use hickory_proto::rr::{Name, Record};

    use super::*;

    fn asked(name: &str) -> Message {
        let mut message = Message::query();
        message.metadata.id = 9;
        message.add_query(Query::query(Name::from_ascii(name).unwrap(), RecordType::A));
        message
    }

    fn answer(name: &str, code: ResponseCode, ttl: u32, soa: Option<(u32, u32)>) -> Vec<u8> {
        let question = asked(name);
        let mut answer = Message::response(question.metadata.id, OpCode::Query);
        answer.metadata.response_code = code;
        answer.add_queries(question.queries.iter().cloned());
        let name = Name::from_ascii(name).unwrap();
        if code == ResponseCode::NoError && soa.is_none() {
            answer.add_answer(Record::from_rdata(
                name.clone(),
                ttl,
                RData::A(A::new(10, 0, 0, 1)),
            ));
        }
        if let Some((soa_ttl, minimum)) = soa {
            answer.authorities.push(Record::from_rdata(
                name.clone(),
                soa_ttl,
                RData::SOA(SOA::new(name.clone(), name, 1, 3600, 600, 86400, minimum)),
            ));
        }
        answer.to_vec().unwrap()
    }

    #[test]
    fn an_answer_is_kept_for_its_shortest_ttl_and_never_past_the_ceiling() {
        assert_eq!(
            lasts(&answer("a.", ResponseCode::NoError, 42, None)),
            Some(Duration::from_secs(42))
        );
        assert_eq!(
            lasts(&answer("a.", ResponseCode::NoError, 86_400, None)),
            Some(LONGEST_KEPT)
        );
    }

    #[test]
    fn a_name_without_such_records_is_kept_by_its_soa_and_an_error_never() {
        assert_eq!(
            lasts(&answer("a.", ResponseCode::NXDomain, 0, Some((900, 60)))),
            Some(Duration::from_secs(60)),
            "the shorter of the SOA's TTL and its minimum"
        );
        assert_eq!(
            lasts(&answer("a.", ResponseCode::NXDomain, 0, None)),
            None,
            "no SOA, not kept"
        );
        assert_eq!(lasts(&answer("a.", ResponseCode::ServFail, 0, None)), None);
        assert_eq!(lasts(&answer("a.", ResponseCode::Refused, 0, None)), None);
        let mut cut = Message::from_vec(&answer("a.", ResponseCode::NoError, 42, None)).unwrap();
        cut.metadata.truncation = true;
        assert_eq!(
            lasts(&cut.to_vec().unwrap()),
            None,
            "an answer cut short is not kept"
        );
    }

    #[test]
    fn the_answer_kept_longest_ago_goes_first_when_full() {
        let mut kept = Kept::default();
        let now = Instant::now();
        for n in 0..=MOST_KEPT {
            let name = format!("n{n}.example.");
            kept.keep(
                Key::of(&asked(&name)).unwrap(),
                &answer(&name, ResponseCode::NoError, 60, None),
                now,
            );
        }
        assert_eq!(kept.len(), MOST_KEPT);
        let first = asked("n0.example.");
        assert!(
            kept.answer(&Key::of(&first).unwrap(), &first, 512, now)
                .is_none(),
            "the first kept went"
        );
        let last_name = format!("n{MOST_KEPT}.example.");
        let last = asked(&last_name);
        assert!(
            kept.answer(&Key::of(&last).unwrap(), &last, 512, now)
                .is_some()
        );
    }
}
