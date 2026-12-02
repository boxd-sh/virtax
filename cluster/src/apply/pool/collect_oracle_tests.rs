use super::*;

/// The collection as it was before it was made cheap: the oracle every
/// state is compared against.
fn before(state: &mut proto::State) {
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
    crate::apply::images::settle(state);
    crate::apply::images::forget_unmade(state);
    let referenced = Referenced::of(state);
    let members: HashSet<String> = members(state).into_iter().map(String::from).collect();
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

const DISKS: [&str; 4] = ["d0", "d1", "d2", "d3"];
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

fn state(dice: &mut Dice) -> proto::State {
    let mut state = proto::State {
        members: vec![worker("w1"), worker("w2")],
        ..Default::default()
    };
    for at in 0..dice.roll(40) {
        let r#use = match dice.roll(4) {
            0 => None,
            1 => Some(Use::Free(proto::segment::Free {})),
            2 => Some(Use::Held(proto::segment::Held {
                by: String::from(dice.of(&NODES)),
                layer: layer(dice),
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
            name: String::from(dice.of(&["v0", "v1"])),
            chain: (0..dice.roll(3))
                .map(|_| proto::ChainLayer {
                    layer: String::from(dice.of(&DISKS)),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
    }
    if dice.chance(30) {
        state.images.push(proto::ImageLayer {
            digest: String::from("sha256:x"),
            layer: String::from(dice.of(&DISKS)),
            made: dice.chance(50),
            ..Default::default()
        });
    }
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
        let mut new = start.clone();
        collect(&mut new);
        assert!(old == new, "{start:?}\nold {old:?}\nnew {new:?}");
        changed += usize::from(old != start);
    }
    assert!(changed > 1_000, "only {changed} states were changed at all");
}
