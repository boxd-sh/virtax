//! How the same_state test reaches a node's state: the only place it names
//! the types and calls that hold the state. Each side of a comparison
//! supplies its own: `make` runs the test in the commit before with that
//! commit's adapter when it has one, so a pull request that changes how a
//! node holds the state changes this file, and the commit before keeps its
//! own.

use virtax_cluster::apply::{Outcome, apply_to};
use virtax_cluster::proto;
use virtax_cluster::state::State;

/// The state as a node holds it.
pub type Held = State;

/// The state a node holds, taken in from the agreed state written whole.
pub fn hold_whole(whole: &[u8]) -> Held {
    State::decode(whole).expect("a start the harness wrote reads")
}

/// `change` applied as a node applies it.
pub fn apply(held: &mut Held, change: proto::Change) -> Outcome {
    apply_to(held, change)
}

/// The agreed state a node holds, whole, as its keep writes it: the bytes
/// themselves, given to the harness as a message, since the agreed state's
/// Rust type has no field for the kinds held as tables.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Whole(Vec<u8>);

impl prost::Message for Whole {
    fn encode_raw(&self, into: &mut impl prost::bytes::BufMut) {
        into.put_slice(&self.0);
    }

    fn merge_field(
        &mut self,
        number: u32,
        wire: prost::encoding::WireType,
        from: &mut impl prost::bytes::Buf,
        context: prost::encoding::DecodeContext,
    ) -> Result<(), prost::DecodeError> {
        prost::encoding::skip_field(wire, number, from, context)
    }

    fn encoded_len(&self) -> usize {
        self.0.len()
    }

    fn clear(&mut self) {
        self.0.clear();
    }
}

/// Whether the fields of `kept` come in the order of their numbers, as prost
/// writes every message.
fn in_field_order(kept: &[u8]) -> bool {
    let mut left = kept;
    let mut last = 0;
    while !left.is_empty() {
        let Ok((number, wire)) = prost::encoding::decode_key(&mut left) else {
            return false;
        };
        if number < last
            || prost::encoding::skip_field(wire, number, &mut left, Default::default()).is_err()
        {
            return false;
        }
        last = number;
    }
    true
}

/// The agreed state `held` stands for, whole, as its keep writes it, so that
/// every change's chain covers what is kept. Bytes that do not read back to
/// the state they were written from, whose fields are not in the order of
/// their numbers, or whose length is not the one the state says, give a
/// state no build leaves, so that the change after which they went wrong is
/// the first that differs. (Read back, not written again: prost writes a
/// map's entries in an order of its own each time.)
pub fn whole(held: &Held) -> Whole {
    let kept = held.encode();
    let reads_back = State::decode(&kept).is_ok_and(|again| again == *held);
    if kept.len() != held.encoded_len() || !in_field_order(&kept) || !reads_back {
        return Whole(prost::Message::encode_to_vec(&proto::State {
            rules: u32::MAX,
            ..Default::default()
        }));
    }
    Whole(kept)
}
