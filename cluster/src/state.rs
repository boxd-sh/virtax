//! The cluster's state as a node holds it: the agreed state, and the pool's
//! places beside it, kept apart from the rest of it by `apply::pool` so that
//! a copy of the state does not copy every place. Together they are the
//! agreed state: that is what is encoded, compared, kept and handed to
//! another node, through this type's own functions only.
//!
//! The pool's places (the state's segments) are read through
//! [`State::segments`] and written only by the calls of `apply::pool`.

use std::ops::{Deref, DerefMut};

use prost::Message;

use crate::apply::Places;
use crate::proto;

/// The agreed state, its pool's places held apart from the rest of it.
///
/// It reads as the agreed state for every part but the pool's places,
/// whose list in the proto it derefs to is empty. Every whole agreed state a
/// node takes in (decoded from its keep or a snapshot, or handed to a test)
/// is made into one by [`State::from`] or [`State::decode`], and a node gives
/// one out whole by [`State::to_proto`], [`State::into_proto`] or
/// [`State::encoded`].
#[derive(Clone, Default)]
pub struct State {
    rest: proto::State,
    places: Places,
}

#[allow(
    deprecated,
    reason = "the state moves the pool's places in and out of the proto"
)]
impl State {
    /// The state `rest` with the pool's places `segments`, in their order:
    /// what `rest` lists of them itself is replaced.
    pub fn from_ordered(
        rest: proto::State,
        segments: impl IntoIterator<Item = proto::Segment>,
    ) -> Self {
        let mut rest = rest;
        rest.segments = Vec::new();
        Self {
            rest,
            places: Places::from_ordered(segments),
        }
    }

    /// The state decoded from `bytes`, encoded as [`State::encoded`] or as a
    /// `proto::State` encodes.
    pub fn decode(bytes: &[u8]) -> Result<Self, prost::DecodeError> {
        proto::State::decode(bytes).map(Self::from)
    }

    /// The agreed state, whole, as a copy.
    pub fn to_proto(&self) -> proto::State {
        self.held_apart();
        let mut whole = self.rest.clone();
        whole.segments = self.places.iter().cloned().collect();
        whole
    }

    /// The agreed state, given out whole.
    pub fn into_proto(self) -> proto::State {
        let mut whole = self.rest;
        whole.segments = self.places.iter().cloned().collect();
        whole
    }

    /// The agreed state, encoded whole: as a `proto::State` with these places
    /// encodes, byte for byte, the pool's places where prost puts their field,
    /// without a copy of the rest.
    pub fn encoded(&self) -> Vec<u8> {
        self.held_apart();
        let rest = self.rest.encode_to_vec();
        let split = encoded_before_segments(&rest);
        let mut whole = Vec::with_capacity(rest.len() + PLACE_ESTIMATE * self.places.len());
        whole.extend_from_slice(&rest[..split]);
        for segment in self.places.iter() {
            prost::encoding::message::encode(SEGMENTS, segment, &mut whole);
        }
        whole.extend_from_slice(&rest[split..]);
        whole
    }

    /// How long [`State::encoded`] is.
    pub fn encoded_size(&self) -> usize {
        self.rest.encoded_len()
            + self
                .places
                .iter()
                .map(|segment| prost::encoding::message::encoded_len(SEGMENTS, segment))
                .sum::<usize>()
    }

    /// The pool's places as the state lists them, in the state's order.
    pub fn segments(&self) -> crate::apply::Segments<'_> {
        self.held_apart();
        crate::apply::Segments::of(&self.places)
    }

    /// That no place was written into the proto this type derefs to, where
    /// it would be lost.
    fn held_apart(&self) {
        debug_assert!(
            self.rest.segments.is_empty(),
            "the pool's places are written only through apply::pool"
        );
    }

    /// Whether what is worked out beside the pool's places is what they give
    /// when it is worked out again, and the collection that ends a change
    /// would free no place it did not look at. Every node checks it now and
    /// then, and says so when it is not: it changes nothing.
    pub fn places_are_whole(&self) -> bool {
        self.places.is_whole() && !crate::apply::would_free_any(self)
    }

    /// The positions of the pool's places written since this was last
    /// asked, appended ones included, in order.
    pub fn take_touched(&mut self) -> std::collections::BTreeSet<u32> {
        self.places.take_touched()
    }

    /// The pool's places with what is worked out beside them, for the pool's
    /// own tests.
    #[cfg(test)]
    pub(crate) fn parts_ref(&self) -> &Places {
        &self.places
    }

    /// The rest of the agreed state and the pool's places, for the pool's
    /// own calls.
    pub(crate) fn parts_mut(&mut self) -> (&mut proto::State, &mut Places) {
        (&mut self.rest, &mut self.places)
    }

    /// Shadows the proto's encoder: the proto a state derefs to lacks the
    /// pool's places.
    #[deprecated(note = "the proto a State derefs to lacks the pool's places: use State::encoded")]
    pub fn encode_to_vec(&self) -> Vec<u8> {
        self.encoded()
    }

    /// Shadows the proto's encoder: the proto a state derefs to lacks the
    /// pool's places.
    #[deprecated(note = "the proto a State derefs to lacks the pool's places: use State::encoded")]
    pub fn encode_length_delimited_to_vec(&self) -> Vec<u8> {
        let mut framed = Vec::new();
        prost::encoding::encode_varint(self.encoded_size() as u64, &mut framed);
        framed.extend(self.encoded());
        framed
    }

    /// Shadows the proto's encoder: the proto a state derefs to lacks the
    /// pool's places.
    #[deprecated(
        note = "the proto a State derefs to lacks the pool's places: use State::encoded_size"
    )]
    pub fn encoded_len(&self) -> usize {
        self.encoded_size()
    }

    /// Shadows the proto's encoder: the proto a state derefs to lacks the
    /// pool's places.
    #[deprecated(note = "the proto a State derefs to lacks the pool's places: use State::encoded")]
    pub fn encode(&self, buf: &mut impl prost::bytes::BufMut) -> Result<(), prost::EncodeError> {
        self.to_proto().encode(buf)
    }

    /// Shadows the proto's encoder: the proto a state derefs to lacks the
    /// pool's places.
    #[deprecated(note = "the proto a State derefs to lacks the pool's places: use State::encoded")]
    pub fn encode_length_delimited(
        &self,
        buf: &mut impl prost::bytes::BufMut,
    ) -> Result<(), prost::EncodeError> {
        self.to_proto().encode_length_delimited(buf)
    }

    /// Shadows the proto's encoder: the proto a state derefs to lacks the
    /// pool's places.
    #[deprecated(note = "the proto a State derefs to lacks the pool's places: use State::encoded")]
    pub fn encode_raw(&self, buf: &mut impl prost::bytes::BufMut) {
        self.to_proto().encode_raw(buf);
    }

    /// Shadows the proto's merge, which would merge into the rest alone:
    /// decode a whole state with [`State::decode`] instead.
    #[deprecated(
        note = "the proto a State derefs to lacks the pool's places: decode with State::decode"
    )]
    pub fn merge(&mut self, buf: impl prost::bytes::Buf) -> Result<(), prost::DecodeError> {
        let mut whole = self.to_proto();
        whole.merge(buf)?;
        *self = Self::from(whole);
        Ok(())
    }

    /// Shadows the proto's merge, which would merge into the rest alone:
    /// decode a whole state with [`State::decode`] instead.
    #[deprecated(
        note = "the proto a State derefs to lacks the pool's places: decode with State::decode"
    )]
    pub fn merge_length_delimited(
        &mut self,
        buf: impl prost::bytes::Buf,
    ) -> Result<(), prost::DecodeError> {
        let mut whole = self.to_proto();
        whole.merge_length_delimited(buf)?;
        *self = Self::from(whole);
        Ok(())
    }

    /// Shadows the proto's clear, which would clear the rest alone.
    #[deprecated(note = "the proto a State derefs to lacks the pool's places: use State::default")]
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// About how many bytes a place takes encoded, for the room an encode asks
/// for before it begins.
const PLACE_ESTIMATE: usize = 64;

/// The field number of the state's segments.
const SEGMENTS: u32 = proto::STATE_SEGMENTS;

/// The field numbers of `proto::State` that prost encodes before its
/// segments (it encodes fields in the order of their numbers), in order: read
/// from the proto when it is built.
const BEFORE_SEGMENTS: &[u32] = proto::STATE_BEFORE_SEGMENTS;

/// Where in `rest`, a state encoded without its segments, the segments' field
/// goes: after every field encoded before it.
fn encoded_before_segments(rest: &[u8]) -> usize {
    let mut at = rest;
    let mut split = 0;
    while !at.is_empty() {
        let Ok((tag, wire)) = prost::encoding::decode_key(&mut at) else {
            return split;
        };
        if !BEFORE_SEGMENTS.contains(&tag) {
            return split;
        }
        if prost::encoding::skip_field(wire, tag, &mut at, Default::default()).is_err() {
            return split;
        }
        split = rest.len() - at.len();
    }
    split
}

#[allow(
    deprecated,
    reason = "the state moves the pool's places in and out of the proto"
)]
impl From<proto::State> for State {
    fn from(whole: proto::State) -> Self {
        let mut rest = whole;
        let segments = std::mem::take(&mut rest.segments);
        Self::from_ordered(rest, segments)
    }
}

impl PartialEq for State {
    fn eq(&self, other: &Self) -> bool {
        self.held_apart();
        other.held_apart();
        self.rest == other.rest && self.places == other.places
    }
}

impl PartialEq<proto::State> for State {
    fn eq(&self, other: &proto::State) -> bool {
        self.to_proto() == *other
    }
}

impl std::fmt::Debug for State {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("State")
            .field("rest", &self.rest)
            .field("places", &self.places)
            .finish()
    }
}

impl Deref for State {
    type Target = proto::State;

    fn deref(&self) -> &proto::State {
        &self.rest
    }
}

/// Writes every part of the agreed state but its segments, which are
/// written only by the pool's calls (`apply::pool`): the list in the proto
/// it derefs to stays empty.
impl DerefMut for State {
    fn deref_mut(&mut self) -> &mut proto::State {
        &mut self.rest
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
