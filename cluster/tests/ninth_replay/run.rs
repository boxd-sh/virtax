//! One log applied as a node of this build applies it, by the build that
//! runs it: the log is read from its bytes, a change a line, so that a build
//! of the eighth rules reads the very log a build of the ninth wrote; each
//! change is applied as `same_state` applies one, and the run holds where a
//! node of the build would (`unappliable` in raft/machine.rs): at a change
//! of a kind the build does not know, or at a raise past the newest rules it
//! applies. After each change the first four bytes of the chain of digests
//! over its outcome and the whole state it left, as `two_architectures`
//! writes them.

use super::adapter;
use super::canonical;
use prost::Message;
use sha2::{Digest, Sha256};
use virtax_cluster::apply::Outcome;
use virtax_cluster::proto;

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn unhex(line: &str) -> Vec<u8> {
    (0..line.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&line[at..at + 2], 16).expect("a log line is hex"))
        .collect()
}

/// What a run came to: a mark after each change it applied and, when it
/// held, where and why.
pub struct Run {
    pub marks: Vec<String>,
    pub held: Option<(usize, String)>,
}

/// Why a node of this build holds at `change`, read from `bytes`: as
/// `unappliable` says it of a state that is not a new cluster's.
fn holds(change: &proto::Change, bytes: &[u8]) -> Option<String> {
    match &change.change {
        None if !bytes.is_empty() => {
            Some(String::from("a change of a kind this build does not know"))
        }
        Some(proto::change::Change::RaiseRules(raise)) if raise.to > virtax_cluster::APPLIES.to => {
            Some(format!(
                "a raise to rules {}, past the rules {} this build applies",
                raise.to,
                virtax_cluster::APPLIES.to
            ))
        }
        _ => None,
    }
}

/// `log` applied from `start`, `each` told every change's place, outcome and
/// the state it left.
pub fn run(
    shape: &canonical::Shape,
    start: &[u8],
    log: &[Vec<u8>],
    mut each: impl FnMut(usize, &Outcome, &adapter::Held),
) -> Run {
    let mut state = adapter::hold_whole(start);
    let mut chain = [0u8; 32];
    let mut marks = Vec::new();
    for (at, bytes) in log.iter().enumerate() {
        let change = proto::Change::decode(bytes.as_slice()).expect("a change of the log reads");
        if let Some(why) = holds(&change, bytes) {
            return Run {
                marks,
                held: Some((at, why)),
            };
        }
        let outcome = adapter::apply(&mut state, change);
        let mut next = Sha256::new();
        next.update(chain);
        match &outcome {
            Outcome::Done(answer) => {
                next.update(b"done");
                next.update(answer.type_name.as_bytes());
                next.update(canonical::canonical_message(
                    shape,
                    &answer.type_name,
                    &answer.bytes,
                ));
            }
            Outcome::Refused(refusal) => {
                next.update(b"refused");
                next.update(refusal.reason.as_bytes());
                next.update(refusal.detail_type.as_bytes());
                next.update(canonical::canonical_message(
                    shape,
                    &refusal.detail_type,
                    &refusal.detail,
                ));
            }
        }
        next.update(canonical::canonical(shape, &adapter::whole(&state)));
        chain = next.finalize().into();
        marks.push(hex(&chain[..4]));
        each(at, &outcome, &state);
    }
    Run { marks, held: None }
}

/// A run as its fixture keeps it: a mark a line, then, when it held, a line
/// `held at N: why`.
pub fn written(run: &Run) -> String {
    let mut out = String::new();
    for mark in &run.marks {
        out.push_str(mark);
        out.push('\n');
    }
    if let Some((at, why)) = &run.held {
        out.push_str(&format!("held at {at}: {why}\n"));
    }
    out
}
