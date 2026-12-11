//! Applies a log of changes (each a length-delimited encoded Change) to an
//! empty state at the given rules, by this build's apply, and writes the
//! state, encoded, to STATE and what each change came to, one line each
//! ("done" or the refusal's detail type), to OUTCOMES. Run by two builds over
//! one log, the two outputs must be the same: compare the states decoded
//! with the `same` example. With CHAIN it writes there, in hex, the chain of
//! SHA-256 digests over each change's outcome line and the parts of the state
//! it left that hold no map (the pool's places, the layers, the volumes, the
//! points taken and the machines' regions), encoded: two builds that leave
//! the same chain left those parts the same after every change. A map is
//! encoded in no set order, so the state encoded whole is not compared so.
//!
//! cargo run -p virtax-cluster --example apply_log -- LOG RULES STATE OUTCOMES [CHAIN]

#![allow(
    deprecated,
    reason = "a tool that writes agreed states read and applied whole"
)]
use prost::Message;
use sha2::{Digest, Sha256};
use virtax_cluster::apply::{Outcome, apply_to};
use virtax_cluster::proto::{self, Change};
use virtax_cluster::state::{Layers, Regions, State, Taken, Volumes};

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (log, rules, state_at, outcomes_at, chain_at) = match args.as_slice() {
        [log, rules, state, outcomes] => (log, rules, state, outcomes, None),
        [log, rules, state, outcomes, chain] => (log, rules, state, outcomes, Some(chain)),
        _ => {
            return Err(std::io::Error::other(
                "apply_log LOG RULES STATE OUTCOMES [CHAIN]",
            ));
        }
    };
    let rules: u32 = rules.parse().map_err(std::io::Error::other)?;
    let (state, outcomes, chain) = applied(&std::fs::read(log)?, rules)?;
    if let Some(chain_at) = chain_at {
        let hex: String = chain.iter().map(|byte| format!("{byte:02x}")).collect();
        std::fs::write(chain_at, hex)?;
    }
    std::fs::write(state_at, state.encode())?;
    std::fs::write(outcomes_at, outcomes)?;
    Ok(())
}

/// The state `log` leaves applied to an empty one at `rules`, what each
/// change came to, a line each, and the chain of digests.
fn applied(log: &[u8], rules: u32) -> std::io::Result<(State, String, [u8; 32])> {
    let mut rest = log;
    let mut state = State::from(proto::State {
        rules,
        ..Default::default()
    });
    let mut outcomes = String::new();
    let mut chain = [0u8; 32];
    while !rest.is_empty() {
        let change = Change::decode_length_delimited(&mut rest).map_err(std::io::Error::other)?;
        let line = match apply_to(&mut state, change) {
            Outcome::Done(_) => String::from("done"),
            Outcome::Refused(refusal) => refusal.detail_type,
        };
        let mut next = Sha256::new();
        next.update(chain);
        next.update(line.as_bytes());
        next.update(without_maps(&state).encode());
        chain = next.finalize().into();
        outcomes.push_str(&line);
        outcomes.push('\n');
    }
    Ok((state, outcomes, chain))
}

/// The parts of `state` that hold no map, as a state of their own.
fn without_maps(state: &State) -> State {
    let mut parts = State::from_ordered(
        proto::State::default(),
        state.segments().iter().map(std::borrow::Cow::into_owned),
    );
    for taken in state.table::<Taken>().in_order() {
        let Ok(_) = parts.put::<Taken>(taken.clone());
    }
    for layer in state.table::<Layers>().in_order() {
        let Ok(_) = parts.put::<Layers>(layer.clone());
    }
    for volume in state.table::<Volumes>().in_order() {
        let Ok(_) = parts.put::<Volumes>(volume.clone());
    }
    for region in state.table::<Regions>().in_order() {
        let Ok(_) = parts.put::<Regions>(region.clone());
    }
    parts
}

#[cfg(test)]
mod tests {
    use prost::Message;
    use virtax_cluster::proto::{self, Change, change};
    use virtax_cluster::state::Accounts;

    #[test]
    fn a_log_with_an_account_leaves_the_account_and_says_done() {
        let mut log = Vec::new();
        Change {
            change: Some(change::Change::AcmeAccount(proto::AcmeAccount {
                issuer: String::from("le"),
                directory: String::from("https://x.example/dir"),
                credentials: vec![1],
            })),
        }
        .encode_length_delimited(&mut log)
        .expect("room");
        let (state, outcomes, _) = super::applied(&log, 4).expect("applied");
        assert_eq!(outcomes, "done\n");
        assert_eq!(state.table::<Accounts>().len(), 1);
    }
}
