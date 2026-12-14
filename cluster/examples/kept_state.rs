//! The state a node kept, read from a copy of its keep directory, never from
//! the node's own: the rows of its store, state.rows. It is written to OUT
//! whole, encoded; one line on standard output says the position, the rules
//! and that it was read from the rows. A keep with no store holding a
//! position (one a build before rules 5 kept whole in state.sqlite) is
//! refused: this build reads no such keep. Run only on a copy: opening the
//! store may make its journal whole.
//!
//!   kept_state KEEP_COPY OUT

use std::path::Path;
use std::process::ExitCode;

use virtax_cluster::state::State;
use virtax_cluster::state::rig::Keeper;

/// The state kept in the store at `rows`, with its position, if the store
/// holds one.
fn from_rows(rows: &Path) -> Result<Option<(Option<u64>, State)>, String> {
    if !rows.is_dir() {
        return Ok(None);
    }
    let keeper =
        Keeper::open(rows).map_err(|error| format!("state.rows cannot be opened: {error}"))?;
    let read = keeper
        .read()
        .map_err(|error| format!("state.rows cannot be read: {error}"))?;
    Ok(read.map(|(at, state)| (at.applied.map(|applied| applied.index), state)))
}

fn kept(keep: &Path, out: &Path) -> Result<String, String> {
    let (applied, whole, from) = match from_rows(&keep.join("state.rows"))? {
        Some((applied, state)) => (applied, state.encode(), "rows"),
        None => {
            return Err(format!(
                "{} holds no store of rows with a position: a keep from before rules 5, which this build does not read",
                keep.display()
            ));
        }
    };
    let rules = State::decode(&whole)
        .map(|state| virtax_cluster::rules_of(&state))
        .map_err(|error| format!("the kept state does not read: {error}"))?;
    std::fs::write(out, &whole)
        .map_err(|error| format!("{} cannot be written: {error}", out.display()))?;
    Ok(serde_json::json!({ "applied": applied, "rules": rules, "from": from }).to_string())
}

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let [keep, out] = words.as_slice() else {
        eprintln!("usage: kept_state KEEP_COPY OUT");
        return ExitCode::from(2);
    };
    match kept(Path::new(keep), Path::new(out)) {
        Ok(said) => {
            println!("{said}");
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("kept_state: {why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use openraft::type_config::alias::{CommittedLeaderIdOf, LogIdOf};
    use openraft::vote::RaftLeaderId;
    use virtax_cluster::proto;
    use virtax_cluster::raft::Types;
    use virtax_cluster::state::rig::KeptAt;
    use virtax_cluster::state::{State, Volumes};

    use super::*;

    fn volume(name: &str) -> proto::Volume {
        proto::Volume {
            name: String::from(name),
            open: Some(String::from("w1")),
            held: Some(String::from("w1")),
            ..Default::default()
        }
    }

    /// A keep as a node leaves it at rules 5: the rows in state.rows at 7,
    /// with two volumes.
    fn raised_keep(dir: &Path) {
        let mut state = State::from(proto::State {
            rules: 5,
            ..Default::default()
        });
        let Ok(_) = state.put::<Volumes>(volume("dsk_before"));
        let Ok(_) = state.put::<Volumes>(volume("dsk_after"));
        let mut whole = State::decode(&state.encode()).expect("reads");
        let touched = whole.take_touched();
        let mut keeper = Keeper::open(&dir.join("state.rows")).expect("opens");
        keeper
            .keep(
                &KeptAt {
                    applied: Some(LogIdOf::<Types>::new(
                        CommittedLeaderIdOf::<Types>::new(1, 1),
                        7,
                    )),
                    membership: Default::default(),
                },
                &touched,
                &whole,
            )
            .expect("kept");
    }

    fn names(whole: &[u8]) -> Vec<String> {
        State::decode(whole)
            .expect("reads")
            .table::<Volumes>()
            .in_order()
            .map(|volume| volume.name.clone())
            .collect()
    }

    #[test]
    fn a_keep_at_the_fifth_rules_is_read_from_its_rows() {
        let dir = tempfile::tempdir().expect("a directory");
        raised_keep(dir.path());
        let out = dir.path().join("kept.state");
        let said = kept(dir.path(), &out).expect("read");
        assert_eq!(said, r#"{"applied":7,"from":"rows","rules":5}"#);
        let whole = std::fs::read(&out).expect("written");
        assert_eq!(names(&whole), ["dsk_after", "dsk_before"]);
    }

    #[test]
    fn a_keep_with_no_rows_is_refused_in_words() {
        let dir = tempfile::tempdir().expect("a directory");
        std::fs::write(dir.path().join("state.sqlite"), b"a whole copy").expect("written");
        let out = dir.path().join("kept.state");
        let refused = kept(dir.path(), &out).expect_err("refused");
        assert!(refused.contains("from before rules 5"), "{refused}");
        assert!(!out.exists(), "nothing is written");
    }
}
