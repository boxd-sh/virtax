//! A layer told whole, or a point's state told kept, with the places it is
//! made of. From the fourth rules on
//! the cluster's record is made to agree with them: the named places are
//! sealed for the layer, whichever worker held them for it, and every other
//! place the reporter still holds for it is free again. A whole is never
//! refused for its places: a report whose places do not fit the record frees
//! nothing and seals everything held for the layer, as the rules before do,
//! and says so loudly.

use std::collections::BTreeSet;

use super::{pool, proto};
use crate::state::State;
use proto::segment::Use;

/// How a whole layer's places are sealed, worked out before anything
/// changes.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Sealing {
    /// Every place held for the layer is sealed, as under the rules before.
    AsBefore,
    /// As before, and the named places the cluster has as free are sealed for
    /// the layer too.
    AsBeforeAnd(Vec<proto::SegmentAt>),
    /// The named places are sealed, and the reporter's other places held for
    /// the layer are free again.
    Named {
        named: BTreeSet<(String, u64)>,
        by: String,
    },
}

pub(super) fn layer_shown(layer: Option<&proto::StoredLayerName>) -> String {
    match layer.and_then(|layer| layer.name.as_ref()) {
        Some(proto::stored_layer_name::Name::Disk(name)) => format!("disk layer {name}"),
        Some(proto::stored_layer_name::Name::Memory(name)) => format!("memory layer {name}"),
        Some(proto::stored_layer_name::Name::State(point)) => format!("the state of {point}"),
        None => String::from("no layer"),
    }
}

/// From the fifth rules: whether a whole of `layer` naming `of` names a
/// place the cluster has held or sealed for another layer.
pub(super) fn names_another_layer(
    state: &State,
    layer: &proto::StoredLayerName,
    of: Option<&proto::Places>,
) -> bool {
    let places = state.segments();
    of.into_iter().flat_map(|of| of.places.iter()).any(|place| {
        match places
            .at(&place.on, place.at)
            .and_then(|(_, segment)| segment.r#use.as_ref())
        {
            Some(Use::Held(held)) => held.layer.as_ref().is_some_and(|held| held != layer),
            Some(Use::Sealed(sealed)) => {
                sealed.layer.as_ref().is_some_and(|sealed| sealed != layer)
            }
            Some(Use::Free(_)) | None => false,
        }
    })
}

/// How the whole of `layer` that `by` reported, naming `of`, is sealed in
/// `state`.
pub(super) fn sealing(
    state: &State,
    layer: &proto::StoredLayerName,
    by: &str,
    of: Option<&proto::Places>,
) -> Sealing {
    let Some(of) = of else {
        return Sealing::AsBefore;
    };
    let shown = layer_shown(Some(layer));
    if of.places.is_empty() {
        tracing::warn!(
            layer = shown,
            by,
            "a whole or kept report names no place: every place held for the layer is sealed"
        );
        return Sealing::AsBefore;
    }
    if by.is_empty() {
        tracing::warn!(
            layer = shown,
            "a whole or kept report names its places without saying who reports it: every place held for the layer is sealed"
        );
        return Sealing::AsBefore;
    }
    let places = state.segments();
    let mut named = BTreeSet::new();
    let mut free = Vec::new();
    let mut fits = true;
    for place in &of.places {
        if !named.insert((place.on.clone(), place.at)) {
            continue;
        }
        let used = places
            .at(&place.on, place.at)
            .and_then(|(_, segment)| segment.r#use.as_ref());
        let other = match used {
            Some(Use::Held(held)) if held.layer.as_ref() == Some(layer) => continue,
            Some(Use::Sealed(sealed)) if sealed.layer.as_ref() == Some(layer) => continue,
            Some(Use::Held(held)) => held.layer.as_ref(),
            Some(Use::Sealed(sealed)) => sealed.layer.as_ref(),
            Some(Use::Free(_)) | None => {
                tracing::error!(
                    layer = shown,
                    by,
                    on = place.on,
                    at = place.at,
                    "a whole or kept report names a place the cluster has as free: it is sealed for the layer, and the report frees nothing"
                );
                free.push(place.clone());
                fits = false;
                continue;
            }
        };
        tracing::error!(
            layer = shown,
            by,
            on = place.on,
            at = place.at,
            other = layer_shown(other),
            "a whole or kept report names a place the cluster has for another layer: it stays that layer's, and the report frees nothing"
        );
        fits = false;
    }
    if !fits {
        return Sealing::AsBeforeAnd(free);
    }
    for (segment, held) in places.held_for(layer) {
        if held.by != by && !named.contains(&(segment.on.clone(), segment.at)) {
            tracing::warn!(
                layer = shown,
                by,
                holder = held.by,
                on = segment.on,
                at = segment.at,
                "a place another worker holds for a layer told whole or kept is not named by the report: it is left as it is"
            );
        }
    }
    Sealing::Named {
        named,
        by: String::from(by),
    }
}

/// Seals `layer`'s places in `state` as `sealing` says, of `by`'s report.
pub(super) fn seal(state: &mut State, layer: &proto::StoredLayerName, by: &str, sealing: Sealing) {
    match sealing {
        Sealing::AsBefore => pool::seal(state, layer, by),
        Sealing::AsBeforeAnd(free) => {
            pool::seal(state, layer, by);
            for place in free {
                state.seal_at(&place.on, place.at, layer);
            }
        }
        Sealing::Named { named, by } => state.seal_named(layer, &named, &by),
    }
}
