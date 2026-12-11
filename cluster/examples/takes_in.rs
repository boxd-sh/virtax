//! Whether this build takes in what a node keeps. Given a COPY of a node's
//! keep (state.sqlite and log/, in the directory the node's configuration
//! names: the packaged defaults are /var/lib/virtax/control for control and
//! /var/lib/virtax/worker for a worker), it copies the copy once more into a
//! scratch directory of its own and opens that the way a node opens its keep
//! at start (`raft::start`: `Log::open`, then `Machine::open`, which takes in the kept state
//! and replays the log after it), so that nothing is ever written into the
//! copy it was given: every file of the copy is hashed before and after, and
//! a difference fails it. Run it as the user the node runs as; root only
//! where the keep is root's.
//!
//! It prints, for the kept state, the replay base and a snapshot set aside,
//! the rows taken in of each kind, or the refusal in the node's words with
//! every key replaced by its length. It replays every entry of the log from
//! the replay base by this build's rules: to the kept state, compared with
//! the state the node kept, and on to the log's end, compared with the state
//! a real start of this build comes to (`raft::start` as ctl-0 and as
//! worker-0, each on a copy of its own) and, given `--end`, with the state
//! the base build's node came to there. It says what each kind of node does
//! at start: a control node refuses a held state, a worker starts held up.
//! It never prints a row, a key, a name, a secret or a certificate: counts,
//! lengths, indexes and the names of fields only; words that may quote the
//! keep have every quoted string replaced by its length.
//!
//!   takes_in [--end END.STATE] COPY [SCRATCH]
//!   takes_in copy LIVE OUT    a copy of a running node's keep: state.sqlite
//!                             by VACUUM INTO, then log/ file by file
//!
//! SCRATCH must not exist or be an empty directory apart from COPY; only
//! what the run made there is removed. A read-only COPY is taken in. The
//! last line is `takes_in: PASSED: …` with exit 0, or `takes_in: FAILED:
//! <the first reason>` with exit 1: a keep whose log does not reach from
//! the replay base to the kept state and on to its end, that has no log, no
//! kept state or no replay base, a state that differs, a start that does not
//! run or is held up, and a copy that changed all fail it. A failing run
//! prints none of the words of the passing line.

#![allow(dead_code, reason = "the test reaches the same calls")]

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use openraft::RaftLogReader;
use openraft::storage::RaftLogStorage;
use sha2::{Digest, Sha256};
use virtax_cluster::apply::{Outcome, apply_to};
use virtax_cluster::proto;
use virtax_cluster::raft::Log;
use virtax_cluster::state::{State, Unreadable, Untaken};

/// The rows of every repeated and map field of a whole agreed state written
/// out, by field name, and 1 or 0 for a singular one: counted as records of
/// each field number, without reading a row.
pub fn rows(whole: &[u8]) -> BTreeMap<&'static str, usize> {
    let mut counts: BTreeMap<&'static str, usize> = proto::STATE_FIELDS
        .iter()
        .map(|(name, _)| (*name, 0))
        .collect();
    let mut left = whole;
    while !left.is_empty() {
        let Ok((number, wire)) = prost::encoding::decode_key(&mut left) else {
            break;
        };
        if let Some((name, _)) = proto::STATE_FIELDS.iter().find(|(_, n)| *n == number) {
            *counts.entry(name).or_default() += 1;
        }
        if prost::encoding::skip_field(wire, number, &mut left, Default::default()).is_err() {
            break;
        }
    }
    counts
}

fn length(key: &str) -> String {
    format!("<a key of {} bytes>", key.len())
}

/// `unread` with every key replaced by its length.
fn redacted(unread: &Unreadable) -> Unreadable {
    match unread {
        Unreadable::Rows(Untaken::SameKey { field, key }) => Unreadable::Rows(Untaken::SameKey {
            field,
            key: length(key),
        }),
        Unreadable::Rows(Untaken::Clash {
            field,
            key,
            index,
            holder,
        }) => Unreadable::Rows(Untaken::Clash {
            field,
            key: length(key),
            index,
            holder: length(holder),
        }),
        Unreadable::Rows(Untaken::NoKey { field }) => Unreadable::Rows(Untaken::NoKey { field }),
        Unreadable::Bytes(error) => Unreadable::Bytes(error.clone()),
        Unreadable::Wire { field, wire } => Unreadable::Wire { field, wire: *wire },
    }
}

/// The node's own words for a kept state it does not take in
/// (`Machine::open`), with every key replaced by its length.
pub fn words(unread: &Unreadable) -> String {
    format!(
        "the kept state cannot be read: {}; it is not opened, and a person must look at it",
        redacted(unread)
    )
}

/// The node's own words for why it is held up on a snapshot set aside that
/// does not read (`Machine::open`), with every key replaced by its length.
pub fn held_words(unread: &Unreadable) -> String {
    format!("the snapshot: {}", redacted(unread))
}

fn files(under: &Path, into: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in std::fs::read_dir(under)? {
        let path = entry?.path();
        if path.is_dir() {
            files(&path, into)?;
        } else {
            into.push(path);
        }
    }
    Ok(())
}

/// Every file under `under` by its path below it, with its SHA-256.
pub fn hashes(under: &Path) -> io::Result<BTreeMap<PathBuf, String>> {
    let mut found = Vec::new();
    files(under, &mut found)?;
    found
        .into_iter()
        .map(|path| {
            let bytes = std::fs::read(&path)?;
            let hash = Sha256::digest(&bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            Ok((path.strip_prefix(under).expect("below").to_owned(), hash))
        })
        .collect()
}

fn copied(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            copied(&path, &target)?;
        } else {
            std::fs::copy(&path, &target)?;
            let mut permissions = std::fs::metadata(&target)?.permissions();
            #[allow(clippy::permissions_set_readonly_false, reason = "the copy in SCRATCH is written to by the node's code; COPY never is")]
            permissions.set_readonly(false);
            std::fs::set_permissions(&target, permissions)?;
        }
    }
    Ok(())
}

/// Which of the states a keep holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Which {
    Kept,
    Base,
    Aside,
}

impl std::fmt::Display for Which {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Kept => "kept state",
            Self::Base => "replay base",
            Self::Aside => "snapshot set aside",
        })
    }
}

/// One state the keep holds: where it was at, its bytes, and the field of
/// its row that does not read as a node writes it, by name.
struct Held {
    what: Which,
    at: Option<u64>,
    bytes: Vec<u8>,
    unreadable: Option<String>,
}

type Types = virtax_cluster::raft::Types;

fn held(sqlite: &Path) -> io::Result<Vec<Held>> {
    use openraft::type_config::alias::{LogIdOf, SnapshotMetaOf, StoredMembershipOf};
    let connection = rusqlite::Connection::open_with_flags(
        sqlite,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| io::Error::other(format!("state.sqlite cannot be opened: {}", chain(&error))))?;
    let mut found = Vec::new();
    for (what, table, query) in [
        (Which::Kept, "kept", "SELECT applied, membership, state FROM kept"),
        (Which::Base, "replay_base", "SELECT applied, membership, state FROM replay_base"),
        (Which::Aside, "set_aside", "SELECT meta, '', snapshot FROM set_aside"),
    ] {
        let Ok(mut statement) = connection.prepare(query) else {
            continue;
        };
        let row = statement
            .query_row([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            })
            .ok();
        let Some((first, membership, bytes)) = row else {
            continue;
        };
        let (at, unreadable) = if what == Which::Aside {
            match serde_json::from_str::<SnapshotMetaOf<Types>>(&first) {
                Ok(meta) => (meta.last_log_id.map(|id| id.index), None),
                Err(_) => (None, Some(format!("{table}.meta, a snapshot's meta,"))),
            }
        } else {
            let at = serde_json::from_str::<Option<LogIdOf<Types>>>(&first);
            let members = serde_json::from_str::<StoredMembershipOf<Types>>(&membership);
            match (at, members) {
                (Ok(at), Ok(_)) => (at.map(|id| id.index), None),
                (Err(_), _) => (None, Some(format!("{table}.applied, a log id,"))),
                (Ok(at), Err(_)) => (
                    at.map(|id| id.index),
                    Some(format!("{table}.membership, a stored membership,")),
                ),
            }
        };
        found.push(Held {
            what,
            at,
            bytes,
            unreadable,
        });
    }
    Ok(found)
}

/// What became of a replay compared with a state the node wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FromBase {
    /// It came to the state the node kept.
    Same,
    /// It came to another state.
    Differs,
    /// It could not be done.
    NotDone,
}

/// What a node of a kind does when it starts on the keep, by this build's
/// code: `raft::start` on a copy of the copy, and for a control node the
/// refusal of a held state that `Cluster::start` adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Starts {
    Opens,
    OpensHeld,
    Refuses,
}

/// What the start of this build made of a keep.
#[derive(Debug, Default)]
pub struct Report {
    pub lines: Vec<String>,
    /// The rows of each state the keep holds that is taken in, by field.
    pub rows_of: BTreeMap<Which, BTreeMap<&'static str, usize>>,
    /// The rows of the state a real start came to, by field.
    pub started: Option<BTreeMap<&'static str, usize>>,
    /// The words of each state not taken in.
    pub refused: Vec<String>,
    /// Why the start is held up, as printed.
    pub held_up: Option<String>,
    /// The replay from the replay base, against the kept state.
    pub from_base: Option<FromBase>,
    /// The changes of that replay done and refused.
    pub done: u64,
    pub refused_changes: u64,
    /// The entries after the state the start came from, read and applied.
    pub replayed: u64,
    /// The replay of every entry after the kept state, against the state a
    /// real start came to; and against the base build's state at the end.
    pub to_end: Option<FromBase>,
    pub against_end: Option<FromBase>,
    pub control: Option<Starts>,
    pub learner: Option<Starts>,
    /// The kinds no state read has a row of.
    pub never: Vec<&'static str>,
    /// Whether every file of the copy has the hash it had before.
    pub unchanged: bool,
    /// Why it failed, the first reason first; empty when it passed.
    pub failures: Vec<String>,
}

impl Report {
    fn say(&mut self, line: String) {
        println!("{line}");
        self.lines.push(line);
    }

    fn fail(&mut self, why: String) {
        self.say(format!("FAILED: {why}"));
        self.failures.push(why);
    }

    pub fn failed(&self) -> bool {
        !self.failures.is_empty()
    }
}

fn counted(report: &mut Report, what: &str, rows: &BTreeMap<&'static str, usize>) {
    let line: Vec<String> = rows
        .iter()
        .filter(|(_, n)| **n > 0)
        .map(|(name, n)| format!("{name} {n}"))
        .collect();
    report.say(format!("{what}: rows: {}", line.join(", ")));
}

/// Words that may quote what was read from the keep, with every quoted
/// string replaced by its length.
pub fn quiet(words: &str) -> String {
    let mut out = String::new();
    let mut rest = words;
    while let Some(at) = rest.find(['"', '`']) {
        let mark = rest[at..].chars().next().expect("a mark");
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        match after.find(mark) {
            Some(end) => {
                out.push_str(&format!("<a string of {} bytes>", after[..end].len()));
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&format!("<{} bytes>", after.len()));
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

fn chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut said = vec![error.to_string()];
    let mut source = error.source();
    while let Some(next) = source {
        said.push(next.to_string());
        source = next.source();
    }
    said.dedup();
    quiet(&said.join(": "))
}

/// The nearest existing ancestor of `path`, made canonical, with the rest
/// of `path` after it: where `path` is, without making it.
fn resolved(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut existing = absolute.as_path();
    let mut rest = Vec::new();
    while !existing.exists() {
        rest.push(existing.file_name().ok_or_else(|| io::Error::other("no such directory"))?);
        existing = existing.parent().ok_or_else(|| io::Error::other("no such directory"))?;
    }
    let mut at = existing.canonicalize()?;
    for part in rest.into_iter().rev() {
        at.push(part);
    }
    Ok(at)
}

/// SCRATCH must not exist or be an empty directory, and must be neither
/// COPY, nor hold it, nor lie inside it: checked before anything is written.
/// Answers whether SCRATCH is to be made (and so removed after).
fn scratch_checked(copy: &Path, scratch: &Path) -> io::Result<bool> {
    let copy = copy
        .canonicalize()
        .map_err(|error| io::Error::other(format!("COPY cannot be read: {}", chain(&error))))?;
    let at = resolved(scratch)?;
    if at == copy || at.starts_with(&copy) || copy.starts_with(&at) {
        return Err(io::Error::other(
            "SCRATCH is COPY, holds it or lies inside it: give a directory apart from it",
        ));
    }
    if !scratch.exists() {
        return Ok(true);
    }
    if !scratch.is_dir() || std::fs::read_dir(scratch)?.next().is_some() {
        return Err(io::Error::other(
            "SCRATCH exists and is not an empty directory: give one that does not exist, or an empty one",
        ));
    }
    Ok(false)
}

/// Takes in the keep at `copy` through copies of it under `scratch`, and,
/// when given, compares the state at the log's end with `end`: the state
/// the base build's node came to there.
pub async fn take_in(copy: &Path, scratch: &Path, end: Option<&Path>) -> io::Result<Report> {
    let made = scratch_checked(copy, scratch)?;
    let mut report = Report::default();
    let before = hashes(copy)?;
    report.say(format!("the copy holds {} files", before.len()));
    std::fs::create_dir_all(scratch)?;
    let result = taken(copy, scratch, end, &mut report).await;
    let mine = ["keep", "control", "worker"].map(|name| scratch.join(name));
    for path in &mine {
        if path.exists() {
            std::fs::remove_dir_all(path)?;
        }
    }
    if made {
        std::fs::remove_dir(scratch)?;
    }
    if let Err(error) = result {
        report.fail(chain(&error));
    }
    let after = hashes(copy);
    report.unchanged = after.as_ref().is_ok_and(|after| *after == before);
    if report.unchanged {
        report.say(format!(
            "the copy: {} files, each with the hash it had before",
            before.len()
        ));
    } else {
        report.fail(String::from(
            "THE COPY CHANGED while it was taken in: it must not be a keep a node uses",
        ));
    }
    let line = report.never.join(", ");
    report.say(format!(
        "kinds with no row in any state read (not exercised): {}",
        if line.is_empty() { "none" } else { &line }
    ));
    Ok(report)
}

/// The log's entries `from..=to`, every one there; or what is missing.
async fn entries_of(
    log: &mut Log,
    from: u64,
    to: u64,
) -> io::Result<Result<Vec<openraft::type_config::alias::EntryOf<virtax_cluster::raft::Types>>, String>>
{
    if to < from {
        return Ok(Ok(Vec::new()));
    }
    let entries = log.try_get_log_entries(from..to + 1).await?;
    for (offset, entry) in entries.iter().enumerate() {
        if entry.log_id.index != from + offset as u64 {
            return Ok(Err(format!("the log lacks entry {}", from + offset as u64)));
        }
    }
    if (entries.len() as u64) < to + 1 - from {
        return Ok(Err(format!("the log lacks entry {}", from + entries.len() as u64)));
    }
    Ok(Ok(entries))
}

/// Applies every entry to `state` by this build's rules; answers the
/// changes done and refused, and the entries read.
fn replayed(
    state: &mut State,
    entries: Vec<openraft::type_config::alias::EntryOf<virtax_cluster::raft::Types>>,
) -> io::Result<(u64, u64, u64)> {
    let (mut done, mut refused, mut read) = (0, 0, 0);
    for entry in entries {
        read += 1;
        if let openraft::EntryPayload::Normal(proposal) = entry.payload {
            let change = <proto::Change as prost::Message>::decode(proposal.change.as_slice())
                .map_err(|_| io::Error::other(format!("entry {} holds no change this build reads", entry.log_id.index)))?;
            match apply_to(state, change) {
                Outcome::Done(_) => done += 1,
                Outcome::Refused(_) => refused += 1,
            }
        }
    }
    Ok((done, refused, read))
}

fn differences(report: &mut Report, one: &State, other: &State, names: (&str, &str)) {
    let (now, then) = (rows(&one.encode()), rows(&other.encode()));
    for (name, n) in &now {
        if then.get(name) != Some(n) {
            report.say(format!("  {name}: {n} {}, {} {}", names.0, then[name], names.1));
        }
    }
}

/// A real start of this build as `name` on a copy of `own` at `at`: what it
/// does, and the state it came to when it runs.
async fn started(
    own: &Path,
    at: &Path,
    name: &str,
) -> io::Result<(Starts, Option<String>, Option<virtax_cluster::raft::Current>)> {
    copied(own, at)?;
    let node = virtax_cluster::NodeName::from(name.to_owned());
    let network = virtax_cluster::raft::Network::new(virtax_cluster::proof::NodeProof::new(None));
    match virtax_cluster::raft::start(&node, at, network).await {
        Ok((raft, shared)) => {
            let held = shared.held();
            let current = shared.current();
            let _ = raft.shutdown().await;
            let control = name.starts_with("ctl-");
            Ok(match (held, control) {
                (None, _) => (Starts::Opens, None, Some(current)),
                (Some(why), true) => (Starts::Refuses, Some(why), Some(current)),
                (Some(why), false) => (Starts::OpensHeld, Some(why), Some(current)),
            })
        }
        Err(error) => Ok((Starts::Refuses, Some(chain(&error)), None)),
    }
}

async fn taken(
    copy: &Path,
    scratch: &Path,
    end_state: Option<&Path>,
    report: &mut Report,
) -> io::Result<()> {
    let own = scratch.join("keep");
    copied(copy, &own)?;
    if !own.join("state.sqlite").is_file() {
        report.fail(String::from("the keep has no state.sqlite"));
        return Ok(());
    }
    if !own.join("log").is_dir() {
        report.fail(String::from("the keep has no log/"));
        return Ok(());
    }
    let states = held(&own.join("state.sqlite"))?;
    for state in &states {
        if let Some(field) = &state.unreadable {
            report.fail(format!("{field} is not what a node writes there"));
        }
    }
    let mut decoded = BTreeMap::new();
    let mut unread = BTreeMap::new();
    let mut seen: BTreeSet<&'static str> = BTreeSet::new();
    for state in &states {
        match State::decode(&state.bytes) {
            Ok(taken) => {
                let rows = rows(&taken.encode());
                seen.extend(rows.iter().filter(|(_, n)| **n > 0).map(|(k, _)| *k));
                counted(report, &format!("{} at {:?}", state.what, state.at), &rows);
                report.rows_of.insert(state.what, rows);
                decoded.insert(state.what, taken);
            }
            Err(refusal) => {
                let said = match state.what {
                    Which::Aside => format!(
                        "the snapshot set aside cannot be read: {}",
                        redacted(&refusal)
                    ),
                    Which::Kept | Which::Base => words(&refusal),
                };
                report.say(format!("{} at {:?}: REFUSED: {said}", state.what, state.at));
                report.refused.push(said.clone());
                if state.what != Which::Aside {
                    report.fail(format!("the {}: {said}", state.what));
                }
                unread.insert(state.what, refusal);
            }
        }
    }
    report.never = proto::STATE_FIELDS
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| !seen.contains(name))
        .collect();
    let at_of = |which: Which| states.iter().find(|s| s.what == which).and_then(|s| s.at);
    let (kept_at, base_at, aside_at) =
        (at_of(Which::Kept), at_of(Which::Base), at_of(Which::Aside));
    let mut log = Log::open(&own.join("log"))?;
    let log_state = log.get_log_state().await?;
    let purged = log_state.last_purged_log_id.map(|id| id.index);
    let last = log_state.last_log_id.map(|id| id.index);
    let committed = log.read_committed().await?.map(|id| id.index);
    report.say(format!(
        "the log: purged to {purged:?}, last {last:?}, committed {committed:?}"
    ));
    let Some(kept) = kept_at else {
        report.fail(String::from("the keep has no kept state: no row in kept"));
        return Ok(());
    };
    let Some(end) = committed.filter(|_| last.is_some()) else {
        report.fail(String::from(
            "the log holds no entry and nothing committed: its journal opens empty",
        ));
        return Ok(());
    };
    if last.is_some_and(|last| last < kept) || end < kept {
        report.fail(format!(
            "the kept state at {kept} is past the log's end (last {last:?}, committed {end})"
        ));
        return Ok(());
    }
    if purged.is_some_and(|purged| purged > kept) {
        report.fail(format!(
            "the log is purged to {purged:?}, past the kept state at {kept}: entries after it are gone"
        ));
        return Ok(());
    }
    let Some(base) = base_at else {
        report.fail(String::from("the keep has no replay base: no row in replay_base"));
        return Ok(());
    };
    if base > kept {
        report.fail(format!("the replay base at {base} is past the kept state at {kept}"));
        return Ok(());
    }
    if purged.is_some_and(|purged| purged > base) {
        report.fail(format!(
            "the log is purged to {purged:?}, past the replay base at {base}: the replay from the base cannot be done"
        ));
        return Ok(());
    }
    let window = match entries_of(&mut log, base + 1, end).await? {
        Ok(entries) => entries,
        Err(gap) => {
            report.fail(format!(
                "{gap}: it does not hold every entry from the replay base at {base} to its end at {end}"
            ));
            return Ok(());
        }
    };
    drop(log);
    let (Some(from), Some(to)) = (decoded.get(&Which::Base), decoded.get(&Which::Kept)) else {
        return Ok(());
    };
    let split = (kept - base) as usize;
    let mut window = window;
    let after_kept = window.split_off(split);
    let mut state = from.clone();
    let (done, refused, _) = replayed(&mut state, window)?;
    let same = state == *to;
    report.from_base = Some(if same { FromBase::Same } else { FromBase::Differs });
    report.done = done;
    report.refused_changes = refused;
    report.say(format!(
        "replayed from the replay base at {base} to the kept state at {kept}: {done} done, {refused} refused; against the kept state: {}",
        if same { "EQUAL" } else { "DIFFERS" }
    ));
    if !same {
        differences(report, &state, to, ("replayed", "kept"));
        report.fail(format!(
            "this build replaying from the replay base at {base} does not come to the state the node kept at {kept}"
        ));
    }
    let (control, control_held, _) = started(&own, &scratch.join("control"), "ctl-0").await?;
    let (learner, learner_held, current) = started(&own, &scratch.join("worker"), "worker-0").await?;
    // Held up on a snapshot set aside that does not read is said in the
    // words of that refusal, keys replaced; every other hold is on rules or
    // a kind of change, with no key.
    let quieted = |why: Option<String>| {
        why.map(|why| match unread.get(&Which::Aside) {
            Some(refusal) => held_words(refusal),
            None => why,
        })
    };
    let (control_held, learner_held) = (quieted(control_held), quieted(learner_held));
    report.control = Some(control);
    report.learner = Some(learner);
    let said = |starts: Starts, why: &Option<String>| match starts {
        Starts::Opens => String::from("runs"),
        Starts::OpensHeld => String::from("RUNS HELD UP"),
        Starts::Refuses => format!("REFUSES: {}", why.as_deref().unwrap_or("")),
    };
    report.say(format!(
        "by node kind, a real start of each: control: {}; worker or ingress: {}",
        said(control, &control_held),
        said(learner, &learner_held)
    ));
    if let Some(why) = learner_held.as_ref().filter(|_| learner == Starts::OpensHeld) {
        report.held_up = Some(why.clone());
        report.fail(format!("the start is held up: {why}"));
    }
    if control != Starts::Opens || learner != Starts::Opens {
        report.fail(String::from("a node of this build does not run on this keep"));
        return Ok(());
    }
    let Some(current) = current else {
        return Ok(());
    };
    let installed = aside_at.filter(|_| decoded.contains_key(&Which::Aside));
    let (mut state, rest) = match installed {
        Some(aside) if aside > kept => {
            let mut log = Log::open(&own.join("log"))?;
            let rest = match entries_of(&mut log, aside + 1, end).await? {
                Ok(rest) => rest,
                Err(gap) => {
                    report.fail(format!("{gap} after the snapshot set aside at {aside}"));
                    return Ok(());
                }
            };
            (decoded[&Which::Aside].clone(), rest)
        }
        _ => (to.clone(), after_kept),
    };
    let from_at = installed.filter(|aside| *aside > kept).unwrap_or(kept);
    let (_, _, read) = replayed(&mut state, rest)?;
    report.replayed = read;
    let at = current.at.0;
    let started_rows = rows(&current.state.encode());
    for (name, n) in &started_rows {
        if *n > 0 {
            seen.insert(name);
        }
    }
    counted(report, "the start", &started_rows);
    report.started = Some(started_rows);
    let same = state == *current.state;
    report.to_end = Some(if same { FromBase::Same } else { FromBase::Differs });
    report.say(format!(
        "replayed on from {from_at} to the log's end at {end}: {read} entries read and applied; the real start came to {at}; against the real start's state: {}",
        if same { "EQUAL" } else { "DIFFERS" }
    ));
    if at != end {
        report.fail(format!("the real start came to {at}, not to the log's end at {end}"));
    }
    if !same {
        differences(report, &state, &current.state, ("replayed", "at the start"));
        report.fail(String::from(
            "the state a real start came to is not the replay of every entry after the kept state",
        ));
    }
    if let Some(end_file) = end_state {
        let bytes = std::fs::read(end_file)?;
        match State::decode(&bytes) {
            Ok(theirs) => {
                let same = theirs == state;
                report.against_end = Some(if same { FromBase::Same } else { FromBase::Differs });
                report.say(format!(
                    "against the base build's state at the log's end: {}",
                    if same { "EQUAL" } else { "DIFFERS" }
                ));
                if !same {
                    differences(report, &state, &theirs, ("here", "the base build's"));
                    report.fail(String::from(
                        "this build does not come to the state the base build came to at the log's end",
                    ));
                }
            }
            Err(refusal) => report.fail(format!("the end state given: {}", redacted(&refusal))),
        }
    }
    report.never = proto::STATE_FIELDS
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| !seen.contains(name))
        .collect();
    Ok(())
}

/// A copy of the keep of a running node: state.sqlite by `VACUUM INTO`,
/// which writes one consistent state of it from a read-only connection, then
/// log/ file by file. The log is copied after the state, so that it holds
/// every entry the copied state was kept at; a log purged past it meanwhile
/// is said when the copy is taken in, and the copy is then taken again.
pub fn copy_live(live: &Path, out: &Path) -> io::Result<()> {
    std::fs::create_dir_all(out)?;
    let from = rusqlite::Connection::open_with_flags(
        live.join("state.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(io::Error::other)?;
    let into = out.join("state.sqlite");
    if into.exists() {
        std::fs::remove_file(&into)?;
    }
    from.execute(
        "VACUUM INTO ?1",
        [into
            .to_str()
            .ok_or_else(|| io::Error::other("a path that is not UTF-8"))?],
    )
    .map_err(io::Error::other)?;
    drop(from);
    let listed = |at: &Path| -> io::Result<Vec<(PathBuf, u64)>> {
        let mut found = Vec::new();
        files(at, &mut found)?;
        let mut sized = found
            .into_iter()
            .map(|path| Ok((path.clone(), std::fs::metadata(&path)?.len())))
            .collect::<io::Result<Vec<_>>>()?;
        sized.sort();
        Ok(sized)
    };
    for attempt in 1..=5 {
        let log = out.join("log");
        if log.exists() {
            std::fs::remove_dir_all(&log)?;
        }
        let before = listed(&live.join("log"))?;
        match copied(&live.join("log"), &log) {
            Ok(()) if listed(&live.join("log"))? == before => {
                println!(
                    "copied: state.sqlite by VACUUM INTO, log/ with {} files",
                    before.len()
                );
                return Ok(());
            }
            _ => println!("the log changed while it was copied (attempt {attempt}); again"),
        }
    }
    Err(io::Error::other(
        "the log kept changing while it was copied: take the copy again",
    ))
}

const USAGE: &str = "takes_in [--end END.STATE] COPY [SCRATCH] | takes_in copy LIVE OUT";

/// The run the command line asks for: the exit code and the last line.
pub async fn run(args: &[String]) -> (i32, String) {
    let mut end = None;
    let mut rest = Vec::new();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if word == "--end" {
            end = words.next().map(PathBuf::from);
        } else {
            rest.push(word.as_str());
        }
    }
    let passed = |report: &Report| {
        format!(
            "takes_in: PASSED: replayed from the replay base the state kept is the same ({} done, {} refused); a control node and a worker opened at the log's end, {} entries read after the state they came from, the same as their start{}; the copy is unchanged",
            report.done,
            report.refused_changes,
            report.replayed,
            if report.against_end.is_some() {
                " and as the base build's state there"
            } else {
                ""
            }
        )
    };
    let judged = |report: Report| match report.failures.first() {
        Some(why) => Err(why.clone()),
        None => Ok(passed(&report)),
    };
    let outcome = match rest.as_slice() {
        ["copy", live, out] => copy_live(Path::new(live), Path::new(out))
            .map(|()| Ok(format!("takes_in: COPIED into {out}"))),
        [copy] => take_in(
            Path::new(copy),
            &std::env::temp_dir().join(format!("takes-in-{}", std::process::id())),
            end.as_deref(),
        )
        .await
        .map(judged),
        [copy, scratch] => take_in(Path::new(copy), Path::new(scratch), end.as_deref())
            .await
            .map(judged),
        _ => Err(io::Error::other(USAGE)),
    };
    match outcome {
        Ok(Ok(line)) => (0, line),
        Ok(Err(why)) => (1, format!("takes_in: FAILED: {why}")),
        Err(error) => (1, format!("takes_in: FAILED: {}", chain(&error))),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (code, line) = run(&args).await;
    println!("{line}");
    std::process::exit(code);
}
