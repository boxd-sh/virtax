#![allow(deprecated, reason = "tests build and read agreed states whole")]
use super::*;
use crate::state::{Kind, Region, Regions};

/// A state with the machines' memory regions listed beside the rest, in
/// their order, as the oracle below reads them.
#[derive(Debug, Clone, Default, PartialEq)]
struct Oracle {
    rest: proto::State,
    regions: Vec<proto::MachineRegion>,
}

impl std::ops::Deref for Oracle {
    type Target = proto::State;

    fn deref(&self) -> &proto::State {
        &self.rest
    }
}

impl std::ops::DerefMut for Oracle {
    fn deref_mut(&mut self) -> &mut proto::State {
        &mut self.rest
    }
}

impl Oracle {
    /// The lists of the state a node holds.
    fn of(state: &State) -> Self {
        Self {
            rest: state.rest(),
            regions: state
                .table::<Regions>()
                .in_order()
                .map(|row| row.region.clone())
                .collect(),
        }
    }

    /// The state a node holds with these lists, each row put in its order.
    fn held(&self) -> State {
        let mut held = State::from(self.rest.clone());
        let rows = self
            .regions
            .iter()
            .map(|region| Region {
                ordinal: 0,
                region: region.clone(),
            })
            .collect();
        for row in <Regions as Kind>::taken_in(rows) {
            let Ok(_) = held.put::<Regions>(row);
        }
        held
    }
}

/// The collection as it was before it was made cheap, with the images'
/// functions and the references of 0d586ddf: the oracle every state is
/// compared against.
fn before(oracle: &mut Oracle) {
    let regions = oracle.regions.clone();
    let state = &mut oracle.rest;
    let points: HashSet<String> = state
        .points
        .iter()
        .map(|point| point.id.clone())
        .chain(state.carried.values().cloned())
        .collect();
    let machines: HashSet<String> = state
        .machines
        .iter()
        .map(|machine| machine.id.clone())
        .collect();
    let moving = state
        .machines
        .iter()
        .any(|machine| machine.moving.is_some());
    state.taken.retain(|taken| {
        points.contains(&taken.point)
            || (moving && taken.machine.is_empty())
            || (!taken.machine.is_empty() && machines.contains(&taken.machine))
            || state
                .machines
                .iter()
                .any(|machine| machine.from.as_deref() == Some(taken.point.as_str()))
    });
    let unready: HashSet<String> = state
        .points
        .iter()
        .filter(|point| !point.ready)
        .map(|point| point.id.clone())
        .collect();
    state.point_on.retain(|point, _| unready.contains(point));
    old_images::settle(state);
    old_images::forget_unmade(state);
    let members: HashSet<String> = members(state).into_iter().map(String::from).collect();
    let referenced = OldReferenced::of(state, &regions);
    for segment in &mut state.segments {
        let free = match &segment.r#use {
            Some(Use::Sealed(sealed)) => sealed
                .layer
                .as_ref()
                .is_some_and(|layer| !referenced.holds(layer)),
            Some(Use::Held(held)) => held.layer.as_ref().is_some_and(|layer| {
                !referenced.holds(layer) && (!members.contains(&held.by) || named_first(layer))
            }),
            Some(Use::Free(_)) | None => false,
        };
        if free {
            segment.r#use = Some(Use::Free(proto::segment::Free {}));
        }
    }
    let used: HashSet<proto::StoredLayerName> = state
        .segments
        .iter()
        .filter_map(layer_of)
        .cloned()
        .collect();
    state.layers.retain_mut(|known| {
        let Some(layer) = known.layer.as_ref() else {
            return false;
        };
        if referenced.holds(layer) || used.contains(layer) {
            return true;
        }
        known.whole = false;
        !known.here.is_empty()
    });
}

fn members(state: &proto::State) -> HashSet<&str> {
    state
        .members
        .iter()
        .filter_map(|member| match member.node.as_ref()?.kind.as_ref()? {
            proto::learner::Kind::Worker(worker) => Some(worker.name.as_str()),
            proto::learner::Kind::Ingress(ingress) => Some(ingress.name.as_str()),
        })
        .collect()
}

/// The images' settling and forgetting as they were at 0d586ddf.
mod old_images {
    use crate::proto;

    struct Digest<'a> {
        hex: &'a str,
    }

    impl<'a> Digest<'a> {
        fn parse(text: &'a str) -> Result<Self, ()> {
            let hex = match text.split_once(':') {
                Some(("sha256", hex)) if hex.len() == 64 => hex,
                Some(("sha512", hex)) if hex.len() == 128 => hex,
                _ => return Err(()),
            };
            match hex
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            {
                true => Ok(Self { hex }),
                false => Err(()),
            }
        }

        fn stem(&self) -> String {
            format!("image-{}-", &self.hex[..24])
        }
    }

    fn mint(count: &mut u64, stem: &str) -> String {
        *count += 1;
        format!("{stem}n{count}")
    }

    fn old_name(layer: &str) -> bool {
        layer.rsplit_once('-').is_some_and(|(_, last)| {
            !last.is_empty() && last.bytes().all(|byte| byte.is_ascii_digit())
        })
    }

    pub fn settle(state: &mut proto::State) {
        let chains: Vec<(String, String)> = state
            .volumes
            .iter()
            .flat_map(|volume| {
                volume
                    .chain
                    .iter()
                    .map(|layer| (volume.name.clone(), layer.layer.clone()))
            })
            .collect();
        for at in 0..state.images.len() {
            let image = &state.images[at];
            let named = chains.iter().any(|(_, layer)| *layer == image.layer);
            let idle_reset = !named && (image.made || !image.maker.is_empty());
            let segments = {
                let layer = crate::apply::disk_layer(&image.layer);
                state
                    .segments
                    .iter()
                    .any(|segment| crate::apply::pool::layer_of(segment) == Some(&layer))
            };
            let stuck = named
                && !image.made
                && old_name(&image.layer)
                && !segments
                && chains.iter().all(|(volume, layer)| {
                    *layer != image.layer
                        || state.making.iter().any(|making| making.disk == *volume)
                });
            if !idle_reset && !stuck {
                continue;
            }
            let Ok(digest) = Digest::parse(&image.digest) else {
                continue;
            };
            let old = image.layer.clone();
            let fresh = mint(&mut state.image_names, &digest.stem());
            let image = &mut state.images[at];
            image.layer.clone_from(&fresh);
            image.generation += 1;
            if idle_reset {
                image.made = false;
                image.size = 0;
                image.says = None;
                image.maker.clear();
                continue;
            }
            for volume in &mut state.volumes {
                for layer in &mut volume.chain {
                    if layer.layer == old {
                        layer.layer.clone_from(&fresh);
                    }
                }
            }
            crate::apply::stored(state, crate::apply::disk_layer(&fresh));
        }
    }

    pub fn forget_unmade(state: &mut proto::State) {
        let named: std::collections::HashSet<&str> = state
            .volumes
            .iter()
            .flat_map(|volume| volume.chain.iter().map(|layer| layer.layer.as_str()))
            .collect();
        let making: std::collections::HashSet<&str> = state
            .making
            .iter()
            .map(|making| making.digest.as_str())
            .collect();
        let keep: Vec<bool> = state
            .images
            .iter()
            .map(|image| {
                image.made
                    || named.contains(image.layer.as_str())
                    || making.contains(image.digest.as_str())
            })
            .collect();
        let mut keeps = keep.into_iter();
        state.images.retain(|_| keeps.next().unwrap_or(true));
    }
}

/// Settling copies as it was at 0d586ddf.
mod old_copies {
    use std::collections::HashSet;

    use crate::proto;

    pub(super) fn settle_copies(state: &mut proto::State) {
        let whole: HashSet<String> = state
            .layers
            .iter()
            .filter(|known| known.whole)
            .filter_map(|known| match known.layer.as_ref()?.name.as_ref()? {
                proto::stored_layer_name::Name::Disk(name) => Some(name.clone()),
                _ => None,
            })
            .collect();
        let making: HashSet<String> = state
            .making
            .iter()
            .map(|making| making.disk.clone())
            .collect();
        let ready: Vec<String> = state
            .disks
            .iter()
            .filter(|disk| !disk.ready && disk.failed.is_none() && !making.contains(&disk.id))
            .filter(|disk| {
                crate::apply::volume_at(state, &disk.id).is_some_and(|at| {
                    state.volumes[at]
                        .chain
                        .iter()
                        .rev()
                        .find(|layer| layer.is() == proto::chain_layer::Is::Frozen)
                        .is_none_or(|layer| whole.contains(&layer.layer))
                })
            })
            .map(|disk| disk.id.clone())
            .collect();
        for disk in &mut state.disks {
            if ready.contains(&disk.id) {
                disk.ready = true;
            }
        }
    }
}

/// The references as they were at 0d586ddf: every name copied.
struct OldReferenced {
    disks: HashSet<String>,
    memory: HashSet<String>,
    states: HashSet<String>,
}

impl OldReferenced {
    fn of(state: &proto::State, regions: &[proto::MachineRegion]) -> Self {
        let disks = state
            .volumes
            .iter()
            .flat_map(|volume| volume.chain.iter().map(|layer| layer.layer.clone()))
            .chain(state.images.iter().map(|image| image.layer.clone()))
            .collect();
        let memory = state
            .taken
            .iter()
            .filter_map(|taken| taken.taken.as_ref())
            .flat_map(|made| made.memory.iter())
            .flat_map(|region| region.layers.iter().cloned())
            .chain(
                regions
                    .iter()
                    .flat_map(|region| region.layers.iter().cloned()),
            )
            .collect();
        let states = state
            .points
            .iter()
            .map(|point| point.id.clone())
            .chain(state.taken.iter().map(|taken| taken.point.clone()))
            .chain(state.carried.values().cloned())
            .collect();
        Self {
            disks,
            memory,
            states,
        }
    }

    fn holds(&self, layer: &proto::StoredLayerName) -> bool {
        match layer.name.as_ref() {
            Some(Name::Disk(name)) => self.disks.contains(name),
            Some(Name::Memory(name)) => self.memory.contains(name),
            Some(Name::State(point)) => self.states.contains(point),
            None => true,
        }
    }
}

/// What followed every applied change at 0d586ddf, pass by pass; the passes
/// that have not changed since are called as they are.
fn settled_before(state: &mut Oracle) {
    on_state(state, crate::apply::public::settle_hosts);
    old_copies::settle_copies(state);
    on_state(state, crate::apply::settle_unplaced);
    on_state(state, crate::apply::fail_points);
    crate::apply::stop_unstartable(state);
    crate::apply::forget_asked_on(state);
    crate::apply::forget_called_off(state);
    crate::apply::forget_disks_waiting(state);
    before(state);
}

/// Runs a pass that takes the node's [`State`] on a bare agreed state.
fn on_state(state: &mut proto::State, pass: impl FnOnce(&mut State)) {
    let mut held = State::from(std::mem::take(state));
    pass(&mut held);
    *state = held.into_rest();
}

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.roll(100) < percent
    }

    fn of<'a>(&mut self, names: &[&'a str]) -> &'a str {
        names[usize::try_from(self.roll(names.len() as u64)).unwrap()]
    }
}

const DISKS: [&str; 7] = [
    "d0",
    "d1",
    "d2",
    "d3",
    "image-000000000000000000000000-n1",
    "image-111111111111111111111111-n2",
    "image-000000000000000000000000-7",
];
const DIGESTS: [&str; 3] = [
    "sha256:0000000000000000000000000000000000000000000000000000000000000000",
    "sha256:1111111111111111111111111111111111111111111111111111111111111111",
    "sha256:x",
];
const VOLUMES: [&str; 3] = ["v0", "v1", "v2"];
const MEMORY: [&str; 4] = ["m0", "m1", "m2", "m3"];
const POINTS: [&str; 4] = ["p0", "p1", "p2", "p3"];
const NODES: [&str; 3] = ["w1", "w2", "w3"];

fn layer(dice: &mut Dice) -> Option<proto::StoredLayerName> {
    let name = match dice.roll(4) {
        0 => Name::Disk(String::from(dice.of(&DISKS))),
        1 => Name::Memory(String::from(dice.of(&MEMORY))),
        2 => Name::State(String::from(dice.of(&POINTS))),
        _ => return None,
    };
    Some(proto::StoredLayerName { name: Some(name) })
}

fn worker(name: &str) -> proto::Member {
    proto::Member {
        node: Some(proto::Learner {
            kind: Some(proto::learner::Kind::Worker(proto::Worker {
                name: String::from(name),
                ..Default::default()
            })),
        }),
        ..Default::default()
    }
}

fn state(dice: &mut Dice) -> Oracle {
    let mut state = Oracle {
        rest: proto::State {
            members: vec![worker("w1"), worker("w2")],
            ..Default::default()
        },
        regions: Vec::new(),
    };
    for at in 0..dice.roll(40) {
        let r#use = match dice.roll(4) {
            0 => None,
            1 => Some(Use::Free(proto::segment::Free {})),
            2 => Some(Use::Held(proto::segment::Held {
                by: String::from(dice.of(&NODES)),
                layer: layer(dice),
                ..Default::default()
            })),
            _ => Some(Use::Sealed(proto::segment::Sealed { layer: layer(dice) })),
        };
        state.segments.push(proto::Segment {
            on: String::from("pool"),
            at,
            r#use,
        });
    }
    for _ in 0..dice.roll(10) {
        state.layers.push(proto::StoredLayer {
            layer: layer(dice),
            whole: dice.chance(50),
            here: match dice.chance(50) {
                true => vec![String::from(dice.of(&NODES))],
                false => Vec::new(),
            },
        });
    }
    for _ in 0..dice.roll(3) {
        state.volumes.push(proto::Volume {
            name: String::from(dice.of(&VOLUMES)),
            chain: (0..dice.roll(4))
                .map(|_| proto::ChainLayer {
                    layer: String::from(dice.of(&DISKS)),
                    is: i32::from(dice.chance(30)),
                })
                .collect(),
            ..Default::default()
        });
    }
    for disk in VOLUMES {
        if dice.chance(30) {
            continue;
        }
        let phase = dice.roll(4);
        state.disks.push(virtax_machine::proto::Disk {
            id: String::from(disk),
            ready: phase == 0,
            failed: (phase == 1).then(|| String::from("failed")),
            ..Default::default()
        });
        if phase == 2 || dice.chance(40) {
            state.making.push(proto::Making {
                disk: String::from(disk),
                digest: String::from(dice.of(&DIGESTS)),
                ..Default::default()
            });
        }
    }
    for _ in 0..dice.roll(3) {
        state.images.push(proto::ImageLayer {
            digest: String::from(dice.of(&DIGESTS)),
            layer: String::from(dice.of(&DISKS)),
            made: dice.chance(50),
            maker: match dice.chance(30) {
                true => String::from("w1"),
                false => String::new(),
            },
            ..Default::default()
        });
    }
    state.image_names = dice.roll(5);
    for _ in 0..dice.roll(3) {
        state.taken.push(proto::PointTaken {
            point: String::from(dice.of(&POINTS)),
            taken: dice.chance(70).then(|| proto::Taken {
                memory: vec![proto::MemoryRegion {
                    layers: vec![String::from(dice.of(&MEMORY))],
                    ..Default::default()
                }],
                ..Default::default()
            }),
            kept: dice.chance(50),
            machine: String::from(dice.of(&["", "x0", "x1"])),
        });
    }
    for _ in 0..dice.roll(3) {
        state.regions.push(proto::MachineRegion {
            machine: String::from(dice.of(&["x0", "x1"])),
            layers: vec![String::from(dice.of(&MEMORY))],
            ..Default::default()
        });
    }
    for _ in 0..dice.roll(3) {
        state.points.push(virtax_machine::proto::Point {
            id: String::from(dice.of(&POINTS)),
            ready: dice.chance(50),
            ..Default::default()
        });
    }
    if dice.chance(30) {
        state
            .carried
            .insert(String::from("x0"), String::from(dice.of(&POINTS)));
    }
    if dice.chance(50) {
        state.machines.push(proto::Placed {
            id: String::from("x0"),
            moving: dice.chance(30).then(|| String::from("w2")),
            from: dice.chance(30).then(|| String::from(dice.of(&POINTS))),
            ..Default::default()
        });
    }
    state
}

#[test]
fn the_cheap_collection_leaves_every_state_as_the_old_one_did() {
    let mut dice = Dice(7);
    let mut changed = 0;
    for _ in 0..20_000 {
        let start = state(&mut dice);
        let mut old = start.clone();
        before(&mut old);
        let mut new = start.held();
        collect(&mut new);
        let new = Oracle::of(&new);
        assert!(new == old, "{start:?}\nold {old:?}\nnew {new:?}");
        changed += usize::from(old != start);
    }
    assert!(changed > 1_000, "only {changed} states were changed at all");
}

#[test]
fn every_pass_after_a_change_leaves_every_state_as_0d586ddf_did() {
    let mut dice = Dice(11);
    let mut changed = 0;
    let mut copies = 0;
    let mut images = 0;
    let mut renamed = 0;
    for _ in 0..60_000 {
        let start = state(&mut dice);
        let mut old = start.clone();
        settled_before(&mut old);
        let mut new = start.held();
        crate::apply::settle(&mut new);
        let new = Oracle::of(&new);
        assert!(new == old, "{start:?}\nold {old:?}\nnew {new:?}");
        changed += usize::from(old != start);
        copies += usize::from(old.disks != start.disks);
        images += usize::from(old.images != start.images || old.volumes != start.volumes);
        renamed += usize::from(old.volumes != start.volumes);
    }
    assert!(changed > 1_000, "only {changed} states were changed at all");
    assert!(copies > 100, "only {copies} states had a copy made ready");
    assert!(images > 100, "only {images} states had an image settled");
    assert!(
        renamed > 100,
        "only {renamed} states had a stuck image's volumes renamed"
    );
}

/// Whether a collection changed the state, as it says, and the state it
/// was given and left.
fn said_and_did(start: &Oracle) -> (bool, Oracle) {
    let mut state = start.held();
    let said = collect(&mut state);
    let state = Oracle::of(&state);
    let differs = state != *start;
    assert_eq!(
        said == Collected::Something,
        differs,
        "it says it changed the state exactly when it did: {start:?}\nafter {state:?}"
    );
    (differs, state)
}

#[test]
fn the_collection_says_it_changed_something_exactly_when_it_did() {
    let mut dice = Dice(13);
    let (mut changed, mut unchanged) = (0, 0);
    for _ in 0..40_000 {
        let (differs, collected) = said_and_did(&state(&mut dice));
        let (again, _) = said_and_did(&collected);
        for differs in [differs, again] {
            changed += usize::from(differs);
            unchanged += usize::from(!differs);
        }
    }
    assert!(
        changed > 1_000 && unchanged > 1_000,
        "{changed} collections changed the state, {unchanged} did not"
    );
}
