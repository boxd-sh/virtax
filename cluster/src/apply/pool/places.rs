//! What keeps the pool's places for a node's state: the agreed state's
//! segments, held apart from the rest of it, in their order, in a vector
//! whose copies share what they have in common, so that a copy of the state
//! does not copy every place.

use std::collections::BTreeSet;

use super::proto;

/// The pool's places in position order, and the positions written since
/// they were last taken ([`Places::take_touched`]).
#[derive(Clone, Default)]
pub struct Places {
    all: rpds::VectorSync<proto::Segment>,
    touched: BTreeSet<u32>,
}

impl Places {
    /// The places `segments`, in their order, none of them touched.
    pub fn from_ordered(segments: impl IntoIterator<Item = proto::Segment>) -> Self {
        let mut all = rpds::VectorSync::new_sync();
        for segment in segments {
            all.push_back_mut(segment);
        }
        Self {
            all,
            touched: BTreeSet::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.all.len()
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Every place, in position order.
    pub fn iter(&self) -> impl Iterator<Item = &proto::Segment> {
        self.all.iter()
    }

    pub fn get(&self, position: usize) -> Option<&proto::Segment> {
        self.all.get(position)
    }

    /// Gives the place at `position` the use `with`, which is touched.
    pub(super) fn set_use(&mut self, position: usize, with: Option<proto::segment::Use>) {
        let Some(known) = self.all.get(position) else {
            return;
        };
        let changed = proto::Segment {
            on: known.on.clone(),
            at: known.at,
            r#use: with,
        };
        self.all.set_mut(position, changed);
        self.touched.insert(position_of(position));
    }

    /// Appends `segment` as the last place, which is touched.
    pub(super) fn push(&mut self, segment: proto::Segment) {
        let position = self.all.len();
        self.all.push_back_mut(segment);
        self.touched.insert(position_of(position));
    }

    /// The positions written since this was last asked, in order, appended
    /// ones included; none are touched after.
    pub fn take_touched(&mut self) -> BTreeSet<u32> {
        std::mem::take(&mut self.touched)
    }
}

/// A position as the touched set holds it: the state never lists anywhere
/// near four thousand million places.
fn position_of(position: usize) -> u32 {
    u32::try_from(position).expect("fewer places than u32 counts")
}

/// The same places in the same order; what was touched is no part of it.
impl PartialEq for Places {
    fn eq(&self, other: &Self) -> bool {
        self.all == other.all
    }
}

impl std::fmt::Debug for Places {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_list().entries(self.all.iter()).finish()
    }
}
