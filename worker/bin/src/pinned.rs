//! What of the pinned disks and points this worker keeps on its own disk.

use std::collections::BTreeSet;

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
}
