//! What of the pinned disks and points this worker keeps on its own disk: the
//! cluster's record says which layers (`Cluster::pinned_here`), and this keeps
//! the storage server pinning exactly those.

use std::collections::{BTreeMap, BTreeSet};

use crate::cluster::Cluster;
use crate::link::{Link, LocalLayer, Order, PinnedHere};
use crate::names::PointId;
use crate::state::AnyLayer;

/// What the link to the storage server says about pins, as it stands.
pub struct Said<'a> {
    /// Whether this worker's view is current ([`Cluster::follows_now`]):
    /// nothing is unpinned from a view that may lack what was agreed.
    pub current: bool,
    pub conversation: u64,
    /// The storage server's store, as it said on this conversation.
    pub store: Option<&'a str>,
    pub keeps_pins: bool,
    pub pinned: &'a BTreeMap<AnyLayer, PinnedHere>,
}

/// What this worker has ordered its storage server to keep pinned, on the
/// conversation it ordered it on.
#[derive(Debug, Default)]
pub struct Pinning {
    conversation: Option<u64>,
    /// Whether this conversation's first orders went: until they have, they
    /// wait for a current view, so that the first pin order of a
    /// conversation names every pin the record has here, and the storage
    /// server's claim of what it kept is whole from it on.
    opened: bool,
    /// Whether this conversation's pin orders were said to wait.
    waited: bool,
    sent: BTreeSet<AnyLayer>,
    unpinned: BTreeSet<AnyLayer>,
}

impl Pinning {
    /// The orders that bring the storage server to keep exactly `wanted`
    /// pinned: nothing to a server that did not say it keeps pins; all of it
    /// on each new conversation, since a server started again may have lost
    /// what it was told; else what joined and what left. What the server says
    /// it keeps pinned and is not wanted, as one left pinned while this
    /// worker's program was not running, is unpinned once a conversation.
    /// Nothing is unpinned while the view is not current: a view not caught
    /// up after a start may name no pins, and an unpin throws a copy away.
    pub fn orders(&mut self, wanted: &BTreeSet<AnyLayer>, said: &Said<'_>) -> Vec<Order> {
        if !said.keeps_pins {
            self.conversation = None;
            return Vec::new();
        }
        if self.conversation != Some(said.conversation) {
            self.conversation = Some(said.conversation);
            self.opened = false;
            self.waited = false;
            self.sent.clear();
            self.unpinned.clear();
        }
        if !self.opened {
            if !said.current {
                if !self.waited {
                    self.waited = true;
                    tracing::info!(
                        conversation = said.conversation,
                        store = said.store.unwrap_or("not said"),
                        "pin orders wait for a current view"
                    );
                }
                return Vec::new();
            }
            self.opened = true;
            if self.waited {
                tracing::info!(
                    conversation = said.conversation,
                    store = said.store.unwrap_or("not said"),
                    pinned = wanted.len(),
                    "pin orders go: the view is current"
                );
            }
        }
        let pin: BTreeSet<AnyLayer> = wanted.difference(&self.sent).cloned().collect();
        self.unpinned.retain(|kept| !wanted.contains(kept));
        let unpin: BTreeSet<AnyLayer> = match said.current {
            true => self
                .sent
                .iter()
                .chain(said.pinned.keys())
                .filter(|kept| !wanted.contains(*kept) && !self.unpinned.contains(*kept))
                .cloned()
                .collect(),
            false => BTreeSet::new(),
        };
        self.unpinned.extend(unpin.iter().cloned());
        match said.current {
            true => self.sent.clone_from(wanted),
            false => self.sent.extend(wanted.iter().cloned()),
        }
        let mut orders = Vec::new();
        if !pin.is_empty() {
            let (layers, states) = split(pin);
            orders.push(Order::Pin { layers, states });
        }
        if !unpin.is_empty() {
            let (layers, states) = split(unpin);
            orders.push(Order::Unpin { layers, states });
        }
        orders
    }
}

/// Keeps the storage server pinning exactly what the cluster's record pins to
/// this worker, as the record changes and as the link to the storage server
/// starts again, until `stop`.
pub async fn keep<C: Cluster>(cluster: &C, link: &Link, stop: tokio_util::sync::CancellationToken) {
    let mut agreed = cluster.changes();
    let mut heard = link.heard.changes();
    let mut pinning = Pinning::default();
    loop {
        let current = cluster.follows_now();
        let kept = cluster.pinned_here();
        let conversation = link.heard.conversation();
        let orders = link.heard.read(|heard| {
            pinning.orders(
                &kept,
                &Said {
                    current,
                    conversation,
                    store: heard.store.as_ref().map(|store| store.id.as_str()),
                    keeps_pins: heard.keeps_pins,
                    pinned: &heard.pinned,
                },
            )
        });
        for order in orders {
            link.order(order);
        }
        tokio::select! {
            () = stop.cancelled() => return,
            _ = agreed.changed() => {}
            _ = heard.changed() => {}
            () = cluster.follows(), if !current => {}
        }
    }
}

fn split(kept: BTreeSet<AnyLayer>) -> (Vec<LocalLayer>, Vec<PointId>) {
    let mut layers = Vec::new();
    let mut states = Vec::new();
    for kept in kept {
        match kept {
            AnyLayer::Disk(layer) => layers.push(LocalLayer::Disk(layer)),
            AnyLayer::Memory(layer) => layers.push(LocalLayer::Memory(layer)),
            AnyLayer::State(point) => states.push(point),
        }
    }
    (layers, states)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wanted(kept: &[AnyLayer]) -> BTreeSet<AnyLayer> {
        kept.iter().cloned().collect()
    }

    fn said(conversation: u64, pinned: &BTreeMap<AnyLayer, PinnedHere>) -> Said<'_> {
        Said {
            current: true,
            conversation,
            store: None,
            keeps_pins: true,
            pinned,
        }
    }

    fn pin(layers: &[&str], states: &[&str]) -> Order {
        Order::Pin {
            layers: layers
                .iter()
                .map(|layer| LocalLayer::Disk((*layer).into()))
                .collect(),
            states: states.iter().map(|point| (*point).into()).collect(),
        }
    }

    fn unpin(layers: &[&str], states: &[&str]) -> Order {
        Order::Unpin {
            layers: layers
                .iter()
                .map(|layer| LocalLayer::Disk((*layer).into()))
                .collect(),
            states: states.iter().map(|point| (*point).into()).collect(),
        }
    }

    fn disk(name: &str) -> AnyLayer {
        AnyLayer::Disk(name.into())
    }

    #[test]
    fn a_server_that_did_not_say_it_keeps_pins_is_sent_none_and_all_once_it_says_so() {
        let mut pinning = Pinning::default();
        let nothing = BTreeMap::new();
        let wanted = wanted(&[disk("image"), AnyLayer::State("p".into())]);
        let older = Said {
            keeps_pins: false,
            ..said(1, &nothing)
        };
        assert!(pinning.orders(&wanted, &older).is_empty());
        assert_eq!(
            pinning.orders(&wanted, &said(1, &nothing)),
            vec![pin(&["image"], &["p"])]
        );
        assert!(
            pinning.orders(&wanted, &said(1, &nothing)).is_empty(),
            "said once"
        );
    }

    #[test]
    fn what_joins_is_pinned_and_what_leaves_is_unpinned() {
        let mut pinning = Pinning::default();
        let nothing = BTreeMap::new();
        pinning.orders(&wanted(&[disk("image"), disk("base")]), &said(1, &nothing));
        assert_eq!(
            pinning.orders(&wanted(&[disk("image"), disk("app")]), &said(1, &nothing)),
            vec![pin(&["app"], &[]), unpin(&["base"], &[])]
        );
        assert_eq!(
            pinning.orders(&wanted(&[]), &said(1, &nothing)),
            vec![unpin(&["app", "image"], &[])],
            "a worker dropped from a pin, or a pin taken away, unpins all of it"
        );
    }

    #[test]
    fn a_new_conversation_is_told_everything_again() {
        let mut pinning = Pinning::default();
        let nothing = BTreeMap::new();
        let wanted = wanted(&[disk("image")]);
        pinning.orders(&wanted, &said(1, &nothing));
        assert_eq!(
            pinning.orders(&wanted, &said(2, &nothing)),
            vec![pin(&["image"], &[])]
        );
    }

    #[test]
    fn what_the_server_keeps_pinned_and_is_not_wanted_is_unpinned_once() {
        let mut pinning = Pinning::default();
        let pinned = BTreeMap::from([
            (disk("image"), PinnedHere::Whole),
            (disk("gone"), PinnedHere::Lacking { room: 0 }),
        ]);
        let wanted = wanted(&[disk("image")]);
        assert_eq!(
            pinning.orders(&wanted, &said(1, &pinned)),
            vec![pin(&["image"], &[]), unpin(&["gone"], &[])]
        );
        assert!(pinning.orders(&wanted, &said(1, &pinned)).is_empty());
        assert_eq!(
            pinning.orders(&wanted, &said(2, &pinned)),
            vec![pin(&["image"], &[]), unpin(&["gone"], &[])],
            "and again on the next conversation, where it says so again"
        );
    }

    #[test]
    fn what_was_unpinned_and_is_wanted_again_is_pinned_again() {
        let mut pinning = Pinning::default();
        let nothing = BTreeMap::new();
        pinning.orders(&wanted(&[disk("image")]), &said(1, &nothing));
        pinning.orders(&wanted(&[]), &said(1, &nothing));
        assert_eq!(
            pinning.orders(&wanted(&[disk("image")]), &said(1, &nothing)),
            vec![pin(&["image"], &[])]
        );
        assert_eq!(
            pinning.orders(&wanted(&[]), &said(1, &nothing)),
            vec![unpin(&["image"], &[])]
        );
    }

    /// A view that is not current unpins nothing, neither what left the
    /// wanted set nor what the server keeps and is not wanted; what it wants
    /// is pinned all the same. Once current, what really went is unpinned.
    #[test]
    fn nothing_is_unpinned_from_a_view_that_is_not_current() {
        let mut pinning = Pinning::default();
        let pinned = BTreeMap::from([
            (disk("image"), PinnedHere::Whole),
            (disk("gone"), PinnedHere::Whole),
        ]);
        let behind = |pinned| Said {
            current: false,
            ..said(1, pinned)
        };
        assert_eq!(
            pinning.orders(&wanted(&[disk("image"), disk("gone")]), &said(1, &pinned)),
            vec![pin(&["gone", "image"], &[])]
        );
        assert!(
            pinning.orders(&wanted(&[]), &behind(&pinned)).is_empty(),
            "a view naming no pins, not current, unpins nothing"
        );
        assert_eq!(
            pinning.orders(&wanted(&[disk("app")]), &behind(&pinned)),
            vec![pin(&["app"], &[])],
            "once the conversation's first orders went, what is wanted is pinned at once"
        );
        assert_eq!(
            pinning.orders(&wanted(&[disk("image")]), &said(1, &pinned)),
            vec![unpin(&["app", "gone"], &[])],
            "once current: what really went unpinned"
        );
    }

    /// A conversation's first pin order waits for a current view and names
    /// all that is pinned here: the storage server sweeps what it kept and
    /// nobody claims from its first pin order on, so a pin a later order
    /// named would be swept and fetched again.
    #[test]
    fn a_conversation_s_first_pin_order_waits_for_a_current_view_and_names_all() {
        let mut pinning = Pinning::default();
        let nothing = BTreeMap::new();
        let behind = |pinned| Said {
            current: false,
            ..said(1, pinned)
        };
        assert!(
            pinning
                .orders(&wanted(&[disk("image")]), &behind(&nothing))
                .is_empty(),
            "nothing from a view not current, on a conversation that has had no order"
        );
        assert_eq!(
            pinning.orders(
                &wanted(&[disk("image"), disk("app"), AnyLayer::State("p".into())]),
                &said(1, &nothing)
            ),
            vec![pin(&["app", "image"], &["p"])],
            "then all of it, in one order"
        );
        assert!(
            pinning
                .orders(&wanted(&[disk("image")]), &behind(&nothing))
                .is_empty(),
            "a view behind afterwards unpins nothing"
        );
        let behind_again = Said {
            current: false,
            ..said(2, &nothing)
        };
        assert!(
            pinning
                .orders(&wanted(&[disk("image")]), &behind_again)
                .is_empty(),
            "a new conversation waits again for a current view"
        );
        assert_eq!(
            pinning.orders(&wanted(&[disk("image")]), &said(2, &nothing)),
            vec![pin(&["image"], &[])]
        );
    }
}
