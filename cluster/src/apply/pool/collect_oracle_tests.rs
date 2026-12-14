#![allow(deprecated, reason = "tests build and read agreed states whole")]
use super::*;
use crate::apply::held;
use crate::state::{CarriedPoint, PointOn, PointsOn, State};
use crate::state::{Region, Regions};

/// A state as the oracle holds it: the volumes, the stored layers, the
/// images and the disks being made in lists of their own beside the rest.
#[derive(Debug, Clone, PartialEq)]
struct Old {
    rest: State,
    volumes: Vec<proto::Volume>,
    layers: Vec<proto::StoredLayer>,
    images: Vec<proto::ImageLayer>,
    making: Vec<proto::Making>,
}

impl Old {
    /// The state a node holds with the same rows, in the same order.
    fn held(&self) -> State {
        let mut held = self.rest.clone();
        for volume in &self.volumes {
            let Ok(_) = held.put::<crate::state::Volumes>(volume.clone());
        }
        for layer in &self.layers {
            let Ok(_) = held.put::<crate::state::Layers>(layer.clone());
        }
        for making in &self.making {
            let Ok(_) = held.put::<crate::state::Makings>(making.clone());
        }
        for image in &self.images {
            let Ok(_) = held.put::<crate::state::Images>(image.clone());
        }
        held
    }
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

/// A state the collection is tried on. Its images have distinct digests,
/// their key; anything else of them is as the dice fall, two images of one
/// layer and a layer the counter mints next included.
fn state(dice: &mut Dice) -> Old {
    let mut volumes: Vec<proto::Volume> = Vec::new();
    let mut layers: Vec<proto::StoredLayer> = Vec::new();
    let mut images: Vec<proto::ImageLayer> = Vec::new();
    let mut making: Vec<proto::Making> = Vec::new();
    let mut state =
        crate::state::members::with_members(proto::State::default(), [worker("w1"), worker("w2")]);
    let mut places = Vec::new();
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
        places.push(proto::Segment {
            on: String::from("pool"),
            at,
            r#use,
        });
    }
    for _ in 0..dice.roll(10) {
        let drawn = proto::StoredLayer {
            layer: layer(dice),
            whole: dice.chance(50),
            here: match dice.chance(50) {
                true => vec![String::from(dice.of(&NODES))],
                false => Vec::new(),
            },
        };
        if layers.iter().all(|known| known.layer != drawn.layer) {
            layers.push(drawn);
        }
    }
    for _ in 0..dice.roll(3) {
        let drawn = proto::Volume {
            name: String::from(dice.of(&VOLUMES)),
            chain: (0..dice.roll(4))
                .map(|_| proto::ChainLayer {
                    layer: String::from(dice.of(&DISKS)),
                    is: i32::from(dice.chance(30)),
                })
                .collect(),
            ..Default::default()
        };
        if volumes.iter().all(|known| known.name != drawn.name) {
            volumes.push(drawn);
        }
    }
    for disk in VOLUMES {
        if dice.chance(30) {
            continue;
        }
        let phase = dice.roll(4);
        crate::apply::put_disk(
            &mut state,
            virtax_machine::proto::Disk {
                id: String::from(disk),
                ready: phase == 0,
                failed: (phase == 1).then(|| String::from("failed")),
                ..Default::default()
            },
        );
        if phase == 2 || dice.chance(40) {
            making.push(proto::Making {
                disk: String::from(disk),
                digest: String::from(dice.of(&DIGESTS)),
                ..Default::default()
            });
        }
    }
    for _ in 0..dice.roll(3) {
        let image = proto::ImageLayer {
            digest: String::from(dice.of(&DIGESTS)),
            layer: String::from(dice.of(&DISKS)),
            made: dice.chance(50),
            maker: match dice.chance(30) {
                true => String::from("w1"),
                false => String::new(),
            },
            ..Default::default()
        };
        if images.iter().all(|other| other.digest != image.digest) {
            images.push(image);
        }
    }
    *state.image_names_mut() = dice.roll(5);
    let (mut points, mut taken) = (Vec::new(), Vec::<proto::PointTaken>::new());
    for _ in 0..dice.roll(3) {
        taken.push(proto::PointTaken {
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
        let machine = String::from(dice.of(&["x0", "x1"]));
        let ordinal = state.table::<Regions>().of_machine(&machine).count();
        let Ok(_) = state.put::<Regions>(Region {
            ordinal: u64::try_from(ordinal).expect("small"),
            region: proto::MachineRegion {
                machine,
                layers: vec![String::from(dice.of(&MEMORY))],
                ..Default::default()
            },
        });
    }
    for _ in 0..dice.roll(3) {
        points.push(virtax_machine::proto::Point {
            id: String::from(dice.of(&POINTS)),
            ready: dice.chance(50),
            ..Default::default()
        });
    }
    if dice.chance(30) {
        let _ = state.put::<Carried>(CarriedPoint::new(
            String::from("x0"),
            String::from(dice.of(&POINTS)),
        ));
    }
    for _ in 0..dice.roll(3) {
        let _ = state.put::<PointsOn>(PointOn::new(
            String::from(dice.of(&POINTS)),
            String::from("w1"),
        ));
    }
    if dice.chance(50) {
        held::put(
            &mut state,
            proto::Placed {
                id: String::from("x0"),
                moving: dice.chance(30).then(|| String::from("w2")),
                from: dice.chance(30).then(|| String::from(dice.of(&POINTS))),
                ..Default::default()
            },
        );
    }
    let mut ids = HashSet::new();
    points.retain(|point: &virtax_machine::proto::Point| ids.insert(point.id.clone()));
    let mut ids = HashSet::new();
    taken.retain(|taken| ids.insert(taken.point.clone()));
    Old {
        rest: crate::state::points::holding_in(state, points, taken).with_places(places),
        volumes,
        layers,
        images,
        making,
    }
}

/// `old` made to hold a stuck image: an image not made, under a name of the
/// old form, that a volume's chain names, with no place held or sealed for
/// its layer and every volume that names it being made. Settling renames
/// such an image's volumes; a state drawn at random holds one about once in
/// five hundred.
fn stuck(old: &mut Old, dice: &mut Dice) {
    const OLD_NAME: &str = "image-000000000000000000000000-7";
    let digest = String::from(dice.of(&DIGESTS[..2]));
    old.images
        .retain(|image| image.digest != digest && image.layer != OLD_NAME);
    old.images.push(proto::ImageLayer {
        digest: digest.clone(),
        layer: String::from(OLD_NAME),
        made: false,
        ..Default::default()
    });
    if old.volumes.is_empty() {
        old.volumes.push(proto::Volume {
            name: String::from(dice.of(&VOLUMES)),
            ..Default::default()
        });
    }
    let chosen = usize::try_from(dice.roll(old.volumes.len() as u64)).expect("a few volumes");
    old.volumes[chosen].chain.push(proto::ChainLayer {
        layer: String::from(OLD_NAME),
        is: 0,
    });
    for volume in &old.volumes {
        if !volume.chain.iter().any(|layer| layer.layer == OLD_NAME)
            || old.making.iter().any(|making| making.disk == volume.name)
        {
            continue;
        }
        if old
            .rest
            .table::<crate::state::Disks>()
            .get(&volume.name)
            .is_none()
        {
            crate::apply::put_disk(
                &mut old.rest,
                virtax_machine::proto::Disk {
                    id: volume.name.clone(),
                    ..Default::default()
                },
            );
        }
        old.making.push(proto::Making {
            disk: volume.name.clone(),
            digest: digest.clone(),
            ..Default::default()
        });
    }
    let layer = crate::apply::disk_layer(OLD_NAME);
    let places: Vec<proto::Segment> = old
        .rest
        .segments()
        .iter()
        .filter(|place| super::layer_of(place) != Some(&layer))
        .cloned()
        .collect();
    old.rest.list_places_anew(places);
}

/// Whether a collection changed the state, as it says, and the state it
/// was given and left.
fn said_and_did(start: &State) -> (bool, State) {
    let mut state = start.clone();
    let said = collect(&mut state);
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
    const DRAWN: u32 = 3_000;
    const STUCK: u32 = 300;
    let mut dice = Dice(13);
    let (mut changed, mut unchanged) = (0, 0);
    let (mut places, mut layers, mut taken) = (0, 0, 0);
    for drawn in 0..DRAWN + STUCK {
        let mut start = state(&mut dice);
        if drawn >= DRAWN {
            stuck(&mut start, &mut dice);
        }
        let held = start.held();
        let (differs, collected) = said_and_did(&held);
        let (again, _) = said_and_did(&collected);
        for differs in [differs, again] {
            changed += usize::from(differs);
            unchanged += usize::from(!differs);
        }
        places += usize::from(collected.segments().iter().ne(held.segments().iter()));
        layers += usize::from(
            collected.table::<crate::state::Layers>() != held.table::<crate::state::Layers>(),
        );
        taken += usize::from(
            collected.table::<crate::state::Taken>() != held.table::<crate::state::Taken>(),
        );
    }
    assert!(
        changed > 1_000 && unchanged > 1_000,
        "{changed} collections changed the state, {unchanged} did not"
    );
    assert!(places > 1_000, "only {places} collections freed places");
    assert!(
        layers > 1_000,
        "only {layers} collections forgot stored layers"
    );
    assert!(taken > 400, "only {taken} collections forgot points taken");
}
