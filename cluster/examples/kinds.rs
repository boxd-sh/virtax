//! Counts what a COPY of a node's log agreed, from index FROM (else the
//! start) to what it has committed: how many changes of each kind and how many
//! bytes their encoded changes take, every report of a batch counted as its
//! own kind; the changes that carry or move the pool's places named apart, with
//! how many places they carry; and the same per hour. Entries carry no time of
//! their own: an entry's hour is the newest time any change read so far
//! carries (a time made, sent or stamped), so the hours are approximate. It
//! prints counts and bytes only, never an id or a value. Point it at a copy:
//! opening a log rewrites its housekeeping files.
//!
//! cargo run --release -p virtax-cluster --example kinds -- COPY_OF_LOG [FROM]

use std::collections::BTreeMap;

use openraft::storage::RaftLogStorage;
use openraft::{EntryPayload, RaftLogReader};
use prost::Message;
use prost_reflect::{DescriptorPool, DynamicMessage, ReflectMessage, Value};
use virtax_cluster::proto::{self, change::Change, reported::Reported};

/// Every message the cluster's protocol has, read from its own files.
fn descriptors() -> DescriptorPool {
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let files = protox::compile(
        [
            "virtax/cluster/cluster.proto",
            "virtax/cluster/ingress.proto",
            "virtax/cluster/services.proto",
            "virtax/cluster/hosted.proto",
            "virtax/cluster/access.proto",
            "virtax/cluster/storage.proto",
            "virtax/cluster/replica.proto",
            "virtax/cluster/nodes.proto",
            "virtax/cluster/changes.proto",
        ],
        [here.join("proto"), here.join("../machine/proto")],
    )
    .expect("the protocol compiles");
    DescriptorPool::from_file_descriptor_set(files).expect("the protocol's descriptors")
}

/// How many of a kind, the bytes of their encoded changes, and the places
/// they carry.
#[derive(Default, Clone, Copy)]
struct Count {
    changes: u64,
    bytes: u64,
    places: u64,
}

impl Count {
    fn add(&mut self, bytes: usize, places: usize) {
        self.changes += 1;
        self.bytes += bytes as u64;
        self.places += places as u64;
    }
}

/// Whether a kind carries or moves the pool's places, and in what way.
fn of_places(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "reported.granted" => "places granted",
        "reported.given_back" => "places given back",
        "reported.whole" => "a layer whole, its places sealed (made_of)",
        "reported.kept" => "a point's state kept, its places sealed (made_of)",
        "reported.room_wanted" => "a piece handed out",
        "reported.room_given" => "a piece given back",
        "reported.moved" => "a move: held places handed over",
        "switch" => "a switch: held places handed over",
        "capacity" => "a worker's room (pool stretches) told",
        "leave" => "a worker's pieces dropped",
        _ => return None,
    })
}

fn reported_kind(reported: &proto::Reported) -> (&'static str, usize) {
    let made_of = reported.made_of.as_ref().map_or(0, |of| of.places.len());
    match &reported.reported {
        Some(Reported::Transition(_)) => ("reported.transition", 0),
        Some(Reported::Granted(granted)) => ("reported.granted", 1 + granted.also.len()),
        Some(Reported::Whole(_)) => ("reported.whole", made_of),
        Some(Reported::Frozen(_)) => ("reported.frozen", 0),
        Some(Reported::Here(_)) => ("reported.here", 0),
        Some(Reported::Gone(_)) => ("reported.gone", 0),
        Some(Reported::Kept(_)) => ("reported.kept", made_of),
        Some(Reported::Ready(_)) => ("reported.ready", 0),
        Some(Reported::Failed(_)) => ("reported.failed", 0),
        Some(Reported::Taken(_)) => ("reported.taken", 0),
        Some(Reported::Regions(_)) => ("reported.regions", 0),
        Some(Reported::Ended(_)) => ("reported.ended", 0),
        Some(Reported::Resolved(_)) => ("reported.resolved", 0),
        Some(Reported::Unreadable(_)) => ("reported.unreadable", 0),
        Some(Reported::Moved(_)) => ("reported.moved", 0),
        Some(Reported::Stayed(_)) => ("reported.stayed", 0),
        Some(Reported::Empty(_)) => ("reported.empty", 0),
        Some(Reported::Waiting(_)) => ("reported.waiting", 0),
        Some(Reported::DiskWaiting(_)) => ("reported.disk_waiting", 0),
        Some(Reported::RoomWanted(_)) => ("reported.room_wanted", 0),
        Some(Reported::RoomGiven(_)) => ("reported.room_given", 0),
        Some(Reported::GivenBack(given)) => ("reported.given_back", given.segments.len()),
        Some(Reported::Dropped(_)) => ("reported.dropped", 0),
        Some(Reported::Local(_)) => ("reported.local", 0),
        None => ("reported.nothing", 0),
    }
}

/// The newest time, in seconds since the epoch, that any field of `message`
/// holds, at any depth.
fn newest(message: &DynamicMessage) -> Option<i64> {
    if message.descriptor().full_name() == "google.protobuf.Timestamp" {
        return message
            .get_field_by_name("seconds")
            .and_then(|seconds| seconds.as_i64())
            .filter(|seconds| *seconds > 0);
    }
    let mut found = None;
    for (_, value) in message.fields() {
        found = found.max(newest_in(value));
    }
    found
}

fn newest_in(value: &Value) -> Option<i64> {
    match value {
        Value::Message(message) => newest(message),
        Value::List(values) => values.iter().filter_map(newest_in).max(),
        Value::Map(map) => map.values().filter_map(newest_in).max(),
        _ => None,
    }
}

fn line(name: &str, count: &Count, all: &Count) -> String {
    let share = |part: u64, whole: u64| match whole {
        0 => 0.0,
        _ => part as f64 * 100.0 / whole as f64,
    };
    format!(
        "{name:<32} {:>9} {:>6.2}%  {:>12} B {:>6.2}%  places {}",
        count.changes,
        share(count.changes, all.changes),
        count.bytes,
        share(count.bytes, all.bytes),
        count.places
    )
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(log) = args.next() else {
        return Err(std::io::Error::other("kinds COPY_OF_LOG [FROM]"));
    };
    let from: u64 = args
        .next()
        .map(|from| from.parse().map_err(std::io::Error::other))
        .transpose()?
        .unwrap_or(0);
    let pool = descriptors();
    let change_descriptor = pool
        .get_message_by_name("virtax.cluster.Change")
        .ok_or_else(|| std::io::Error::other("the protocol has no Change"))?;
    let mut log = virtax_cluster::raft::Log::open(std::path::Path::new(&log))?;
    let first = log
        .get_log_state()
        .await?
        .last_purged_log_id
        .map_or(0, |id| id.index + 1);
    let mut at = from.max(first);
    let Some(committed) = log.read_committed().await?.map(|id| id.index) else {
        println!("from {at} to nothing: the log has committed nothing");
        return Ok(());
    };
    let mut kinds: BTreeMap<String, Count> = BTreeMap::new();
    let mut names: BTreeMap<u32, String> = BTreeMap::new();
    let mut hours: BTreeMap<i64, (Count, Count)> = BTreeMap::new();
    let mut all = Count::default();
    let mut other_entries = 0u64;
    let mut clock: Option<i64> = None;
    let (mut first_time, mut last_time) = (None, None);
    let start = at;
    while at <= committed {
        let to = (at + 256).min(committed + 1);
        let entries = log.try_get_log_entries(at..to).await?;
        if entries.is_empty() {
            break;
        }
        for entry in &entries {
            let EntryPayload::Normal(proposal) = &entry.payload else {
                other_entries += 1;
                continue;
            };
            let bytes = proposal.change.len();
            let change =
                proto::Change::decode(proposal.change.as_slice()).map_err(std::io::Error::other)?;
            if let Ok(dynamic) =
                DynamicMessage::decode(change_descriptor.clone(), proposal.change.as_slice())
                && let Some(seen) = newest(&dynamic)
            {
                clock = clock.max(Some(seen));
            }
            if clock.is_some() {
                first_time = first_time.or(clock);
                last_time = clock;
            }
            let hour = clock.map_or(-1, |seconds| seconds.div_euclid(3600));
            all.add(bytes, 0);
            let reports: Vec<proto::Reported> = match &change.change {
                Some(Change::Reported(reported)) => vec![reported.clone()],
                Some(Change::ReportedMany(many)) => many.reports.clone(),
                _ => Vec::new(),
            };
            let parts: Vec<(String, usize, usize)> = match reports.is_empty() {
                false => reports
                    .iter()
                    .map(|reported| {
                        let (kind, places) = reported_kind(reported);
                        (String::from(kind), reported.encoded_len(), places)
                    })
                    .collect(),
                true => {
                    let kind = change
                        .change
                        .as_ref()
                        .and_then(|kind| {
                            change_descriptor
                                .oneofs()
                                .next()
                                .and_then(|oneof| {
                                    oneof
                                        .fields()
                                        .find(|field| field.number() == kind_number(kind))
                                })
                                .map(|field| {
                                    names
                                        .entry(field.number())
                                        .or_insert_with(|| field.name().to_owned())
                                        .clone()
                                })
                        })
                        .unwrap_or_else(|| String::from("nothing"));
                    vec![(kind, bytes, 0)]
                }
            };
            let total: usize = parts
                .iter()
                .map(|(_, bytes, _)| *bytes)
                .sum::<usize>()
                .max(1);
            for (kind, part, places) in parts {
                let share = bytes * part / total;
                let carries = of_places(&kind).is_some();
                kinds.entry(kind).or_default().add(share, places);
                let (every, placed) = hours.entry(hour).or_default();
                every.add(share, 0);
                if carries {
                    placed.add(share, places);
                }
            }
        }
        at = to;
    }
    let read = all.changes + other_entries;
    println!(
        "from {start} to {committed}: {read} entries, {} changes ({} B of encoded changes), {other_entries} other entries",
        all.changes, all.bytes
    );
    match (first_time, last_time) {
        (Some(first), Some(last)) => println!(
            "times carried by the changes: from {first} to {last} (seconds since the epoch), {} hours",
            (last - first) / 3600
        ),
        _ => println!("no change carried a time"),
    }
    let reckoned = kinds.values().fold(Count::default(), |mut sum, count| {
        sum.changes += count.changes;
        sum.bytes += count.bytes;
        sum
    });
    println!();
    println!("kind (each report of a batch apart)  count  share  bytes  share  places");
    let mut ordered: Vec<(&String, &Count)> = kinds.iter().collect();
    ordered.sort_by_key(|(_, count)| std::cmp::Reverse(count.bytes));
    for (kind, count) in &ordered {
        println!("{}", line(kind, count, &reckoned));
    }
    println!();
    println!("carrying or moving the pool's places:");
    let mut placed = Count::default();
    for (kind, count) in &ordered {
        if let Some(what) = of_places(kind) {
            println!("{}  ({what})", line(kind, count, &reckoned));
            placed.changes += count.changes;
            placed.bytes += count.bytes;
            placed.places += count.places;
        }
    }
    println!("{}", line("all of them", &placed, &reckoned));
    println!();
    println!(
        "per hour (of the newest time read so far; -1: before any): all, then those of places"
    );
    for (hour, (every, of_places)) in &hours {
        println!(
            "{hour:>8}  {:>7} changes {:>11} B   places: {:>7} changes {:>11} B {:>7} places",
            every.changes, every.bytes, of_places.changes, of_places.bytes, of_places.places
        );
    }
    Ok(())
}

/// The field number of a change's kind, as the protocol numbers it.
fn kind_number(kind: &Change) -> u32 {
    let mut encoded = Vec::new();
    kind.encode(&mut encoded);
    let mut slice = encoded.as_slice();
    prost::encoding::decode_key(&mut slice).map_or(0, |(tag, _)| tag)
}
