//! What of the pinned disks and points this worker keeps on its own disk.

use std::collections::{BTreeMap, BTreeSet};

use crate::cluster::Cluster;
use crate::link::{Link, LocalLayer, Order, PinnedHere};
use crate::names::{PointId, VolumeName};
use crate::state::{AnyLayer, State};

/// A disk or a point the cluster has pinned, of this worker's architecture.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pinned {
    Disk(VolumeName),
    Point(PointId),
}

/// Every layer this worker is to keep whole for `pinned`, each once: of a
/// disk, the layers under the one its machine writes; of a point, those of
/// its disks, its memory and its state. Only what is whole in the pool is
/// kept: what is still on its way there joins once it is.
pub fn layers<'a>(
    state: &State,
    pinned: impl IntoIterator<Item = &'a Pinned>,
) -> BTreeSet<AnyLayer> {
    let mut kept = BTreeSet::new();
    for pinned in pinned {
        match pinned {
            Pinned::Disk(volume) => disk(state, volume, &mut kept),
            Pinned::Point(point) => {
                let Some(found) = state.points.get(point) else {
                    continue;
                };
                for disk in &found.disks {
                    self::disk(state, &disk.volume, &mut kept);
                }
                kept.extend(
                    found
                        .memory()
                        .filter(|layer| state.memory.get(*layer).is_some_and(|memory| memory.whole))
                        .cloned()
                        .map(AnyLayer::Memory),
                );
                if found.kept_in_pool {
                    kept.insert(AnyLayer::State(point.clone()));
                }
            }
        }
    }
    kept
}

fn disk(state: &State, volume: &VolumeName, kept: &mut BTreeSet<AnyLayer>) {
    let Some(found) = state.volumes.get(volume) else {
        return;
    };
    kept.extend(
        found
            .frozen
            .iter()
            .filter(|layer| {
                state
                    .layers
                    .get(*layer)
                    .is_some_and(crate::state::Layer::is_whole)
            })
            .cloned()
            .map(AnyLayer::Disk),
    );
}

/// What the link to the storage server says about pins, as it stands.
pub struct Said<'a> {
    pub conversation: u64,
    pub keeps_pins: bool,
    pub pinned: &'a BTreeMap<AnyLayer, PinnedHere>,
}

/// What this worker has ordered its storage server to keep pinned, on the
/// conversation it ordered it on.
#[derive(Debug, Default)]
pub struct Pinning {
    conversation: Option<u64>,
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
    pub fn orders(&mut self, wanted: &BTreeSet<AnyLayer>, said: &Said<'_>) -> Vec<Order> {
        if !said.keeps_pins {
            self.conversation = None;
            return Vec::new();
        }
        if self.conversation != Some(said.conversation) {
            self.conversation = Some(said.conversation);
            self.sent.clear();
            self.unpinned.clear();
        }
        let pin: BTreeSet<AnyLayer> = wanted.difference(&self.sent).cloned().collect();
        let unpin: BTreeSet<AnyLayer> = self
            .sent
            .iter()
            .chain(said.pinned.keys())
            .filter(|kept| !wanted.contains(*kept) && !self.unpinned.contains(*kept))
            .cloned()
            .collect();
        self.unpinned.retain(|kept| !wanted.contains(kept));
        self.unpinned.extend(unpin.iter().cloned());
        self.sent.clone_from(wanted);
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

/// Keeps the storage server pinning exactly what `wanted` says of the
/// cluster's state, as the state changes and as the link to the storage server
/// starts again, until `stop`.
pub async fn keep<C: Cluster>(
    cluster: &C,
    link: &Link,
    wanted: impl Fn(&State) -> BTreeSet<AnyLayer>,
    stop: tokio_util::sync::CancellationToken,
) {
    let mut agreed = cluster.changes();
    let mut heard = link.heard.changes();
    let mut pinning = Pinning::default();
    loop {
        let kept = wanted(&cluster.state());
        let conversation = link.heard.conversation();
        let orders = link.heard.read(|heard| {
            pinning.orders(
                &kept,
                &Said {
                    conversation,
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
    use crate::state::{
        Boot, Disk, Kept, Layer, LayerIs, MemoryLayer, Point, Region, Saved, Shape, Taken, Volume,
    };

    fn layer(state: &mut State, name: &str, whole: bool) {
        state.layers.insert(
            name.into(),
            Layer {
                is: LayerIs::Frozen { whole },
                segments: Vec::new(),
            },
        );
    }

    fn volume(state: &mut State, name: &str, frozen: &[&str], live: Option<&str>) {
        state.volumes.insert(
            name.into(),
            Volume {
                size: 1 << 20,
                frozen: frozen.iter().map(|layer| (*layer).into()).collect(),
                live: live.map(Into::into),
                open: None,
                held: None,
                left: None,
            },
        );
    }

    fn memory(state: &mut State, name: &str, whole: bool) {
        state.memory.insert(
            name.into(),
            MemoryLayer {
                size: 1 << 20,
                segments: Vec::new(),
                whole,
                here: BTreeSet::new(),
            },
        );
    }

    fn point(state: &mut State, name: &str, volumes: &[&str], memory: &[&str]) {
        state.points.insert(
            name.into(),
            Point {
                of: "m".into(),
                kept: Kept::ForCallers,
                shape: Shape {
                    cpus: 1,
                    memory: 1 << 20,
                    boot: "root".into(),
                    nets: Vec::new(),
                },
                boot: Boot::Firmware {
                    firmware: "/firmware".into(),
                },
                taken: Some(Taken {
                    on: "worker-0".into(),
                    state: Saved(Vec::new()),
                    memory: vec![Region {
                        at: 0,
                        size: 1 << 20,
                        layers: memory.iter().map(|layer| (*layer).into()).collect(),
                    }],
                    disks: Vec::new(),
                }),
                kept_in_pool: true,
                segments: Vec::new(),
                disks: volumes
                    .iter()
                    .map(|volume| Disk {
                        name: "root".into(),
                        volume: (*volume).into(),
                    })
                    .collect(),
                ready: true,
                failed: false,
            },
        );
    }

    fn disks(names: &[&str]) -> BTreeSet<AnyLayer> {
        names
            .iter()
            .map(|name| AnyLayer::Disk((*name).into()))
            .collect()
    }

    fn state() -> State {
        let mut state = State::new(1 << 20, Vec::new());
        layer(&mut state, "image", true);
        layer(&mut state, "base", true);
        layer(&mut state, "pushing", false);
        layer(&mut state, "written", false);
        volume(
            &mut state,
            "from-image",
            &["image", "base"],
            Some("written"),
        );
        volume(&mut state, "frozen-late", &["image", "pushing"], None);
        layer(&mut state, "taken", true);
        volume(&mut state, "point-root", &["image", "taken"], None);
        memory(&mut state, "memory-whole", true);
        memory(&mut state, "memory-saving", false);
        point(
            &mut state,
            "p",
            &["point-root"],
            &["memory-whole", "memory-saving"],
        );
        state
    }

    #[test]
    fn a_pinned_disk_keeps_the_layers_under_the_one_its_machine_writes() {
        let state = state();
        assert_eq!(
            layers(&state, &[Pinned::Disk("from-image".into())]),
            disks(&["image", "base"])
        );
    }

    #[test]
    fn a_layer_still_on_its_way_into_the_pool_is_kept_once_it_is_whole() {
        let mut state = state();
        let pinned = [Pinned::Disk("frozen-late".into())];
        assert_eq!(layers(&state, &pinned), disks(&["image"]));
        layer(&mut state, "pushing", true);
        assert_eq!(layers(&state, &pinned), disks(&["image", "pushing"]));
    }

    #[test]
    fn a_pinned_point_keeps_its_disks_its_whole_memory_and_its_state() {
        let mut state = state();
        let pinned = [Pinned::Point("p".into())];
        let mut wanted = disks(&["image", "taken"]);
        wanted.insert(AnyLayer::Memory("memory-whole".into()));
        wanted.insert(AnyLayer::State("p".into()));
        assert_eq!(layers(&state, &pinned), wanted);
        state
            .points
            .get_mut(&PointId::from("p"))
            .unwrap()
            .kept_in_pool = false;
        wanted.remove(&AnyLayer::State("p".into()));
        assert_eq!(
            layers(&state, &pinned),
            wanted,
            "a state not in the pool yet is not kept yet"
        );
    }

    #[test]
    fn a_layer_shared_by_two_pinned_things_is_kept_once() {
        let state = state();
        let kept = layers(
            &state,
            &[Pinned::Disk("from-image".into()), Pinned::Point("p".into())],
        );
        assert_eq!(
            kept.iter()
                .filter(|layer| **layer == AnyLayer::Disk("image".into()))
                .count(),
            1
        );
        assert_eq!(kept.len(), 5);
    }

    #[test]
    fn what_the_record_has_not_is_nothing_to_keep() {
        let state = state();
        assert!(
            layers(
                &state,
                &[Pinned::Disk("gone".into()), Pinned::Point("gone".into()),],
            )
            .is_empty()
        );
    }

    fn wanted(kept: &[AnyLayer]) -> BTreeSet<AnyLayer> {
        kept.iter().cloned().collect()
    }

    fn said(conversation: u64, pinned: &BTreeMap<AnyLayer, PinnedHere>) -> Said<'_> {
        Said {
            conversation,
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
}
