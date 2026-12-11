//! How the same_state test reaches a node's state at c99c70bf (BASE0), the
//! last commit before any kind was held as a table: a node holds a
//! `state::State` that wraps the agreed `proto::State`, keeps it as
//! `encode_to_vec` of that message (raft/machine.rs `keep`) and sends it
//! whole the same way (raft/machine.rs `snapshot`).

use prost::Message;
use virtax_cluster::apply::{Outcome, apply_to};
use virtax_cluster::proto;
use virtax_cluster::state::State;

/// The state as a node holds it, with the bytes its keep writes.
pub struct Held(State);

impl Held {
    /// The agreed state as the keep writes it.
    pub fn encode(&self) -> Vec<u8> {
        self.0.agreed().encode_to_vec()
    }
}

/// The state a node holds, taken in from the agreed state written whole.
pub fn hold_whole(whole: &[u8]) -> Held {
    Held(State::from(
        proto::State::decode(whole).expect("a start the harness wrote reads"),
    ))
}

/// `change` applied as a node applies it.
pub fn apply(held: &mut Held, change: proto::Change) -> Outcome {
    apply_to(&mut held.0, change)
}

/// The agreed state whole: the message itself.
pub type Whole = proto::State;

/// The agreed state `held` stands for, whole.
pub fn whole(held: &Held) -> Whole {
    held.0.agreed().clone()
}
