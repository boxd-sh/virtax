//! What one applied change costs against the size of the state, pass by
//! pass, with the clone, encode and decode of the whole state beside it.
//!
//! The state is generated in staging's shape during the walk of 3 Dec 2026
//! (213 volumes, about 1,800 layers over all chains, 1,100 layers, 77
//! points, 19,823 segments), times a factor for what history leaves (volumes,
//! layers, points, machines) and a factor for the pool's high-water mark
//! (segments). Run it in release:
//!
//! VIRTAX_MEASURE_SHAPES=1x1,10x1,1x10,10x10 cargo test --release -p virtax-cluster --lib measure -- --ignored --nocapture
//!
//! Each shape is HISTORYxPOOL; the default is the four above.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use std::time::{Duration, Instant};

use super::*;
use proto::segment::Use;
use proto::stored_layer_name::Name;

const VOLUMES: usize = 213;
const MACHINES: usize = 9;
const POINTS: usize = 77;
const SEGMENTS: usize = 19_823;
const GROUP: usize = 3;
const GROUP_LAYERS: usize = 4;
const IMAGES: usize = 4;
const MACHINE_REGION_LAYERS: usize = 6;
const SEALED_PER_DISK_LAYER: usize = 5;
const SEALED_PER_MEMORY_LAYER: usize = 26;
const SEGMENT: u64 = 64 << 20;
const WORKERS: [&str; 2] = ["worker-0", "worker-1"];
const POOLS: [&str; 2] = ["storage-1", "storage-2"];

fn named(name: Name) -> Option<proto::StoredLayerName> {
    Some(proto::StoredLayerName { name: Some(name) })
}

fn link(layer: &str, is: proto::chain_layer::Is) -> proto::ChainLayer {
    proto::ChainLayer {
        layer: String::from(layer),
        is: is as i32,
    }
}

fn member(kind: proto::learner::Kind) -> proto::Member {
    proto::Member {
        node: Some(proto::Learner { kind: Some(kind) }),
        ..Default::default()
    }
}

fn block(name: &str, disk: &str) -> model::Device {
    model::Device {
        kind: Some(model::device::Kind::Block(model::BlockDevice {
            name: String::from(name),
            disk: String::from(disk),
            mount_at: None,
        })),
    }
}

/// A state shaped like staging's during the walk, `history` times what
/// history leaves and `pool` times the segments.
fn generated(history: usize, pool: usize) -> State {
    let mut regions = Vec::new();
    let members: Vec<proto::Member> = WORKERS
        .iter()
        .map(|name| {
            member(proto::learner::Kind::Worker(proto::Worker {
                name: String::from(*name),
                ..Default::default()
            }))
        })
        .chain(std::iter::once(member(proto::learner::Kind::Ingress(
            proto::Ingress {
                name: String::from("virtax-ingress-0"),
                ..Default::default()
            },
        ))))
        .collect();
    let mut state = crate::state::members::with_members(proto::State::default(), members);
    let mut disk_layers: Vec<String> = Vec::new();
    let mut memory_layers: Vec<String> = Vec::new();
    let mut images = Vec::new();
    for image in 0..IMAGES {
        let layer = format!("image-{image:024x}-n1");
        images.push(proto::ImageLayer {
            digest: format!("sha256:{image:064x}"),
            layer: layer.clone(),
            made: true,
            ..Default::default()
        });
        disk_layers.push(layer);
    }
    let volumes = VOLUMES * history;
    let mut stamp: u64 = 0x18ed_7000_0000_0000;
    for group in 0..volumes.div_ceil(GROUP) {
        let image = format!("image-{:024x}-n1", group % IMAGES);
        let prefix: Vec<String> = (0..GROUP_LAYERS)
            .map(|at| format!("lyr_{group:012x}{at:08x}"))
            .collect();
        disk_layers.extend(prefix.iter().cloned());
        for member in 0..GROUP {
            let at = group * GROUP + member;
            if at >= volumes {
                break;
            }
            let disk = format!("dsk_{at:020x}");
            let mut chain = vec![link(&image, proto::chain_layer::Is::Frozen)];
            chain.extend(
                prefix
                    .iter()
                    .map(|layer| link(layer, proto::chain_layer::Is::Frozen)),
            );
            let own = 2 + at % 3;
            for step in 0..own {
                stamp += 0x0001_0000_0000;
                let layer = format!("{disk}.{stamp:016x}");
                let is = if step + 1 == own {
                    proto::chain_layer::Is::Live
                } else {
                    proto::chain_layer::Is::Frozen
                };
                chain.push(link(&layer, is));
                disk_layers.push(layer);
            }
            assert!(
                state
                    .put::<crate::state::Volumes>(proto::Volume {
                        name: disk.clone(),
                        size: 10 << 30,
                        chain,
                        ..Default::default()
                    })
                    .is_ok_and(|before| before.is_none())
            );
            put_disk(
                &mut state,
                model::Disk {
                    id: disk,
                    size: 10 << 30,
                    ready: true,
                    name: format!("disk-{at}"),
                    ..Default::default()
                },
            );
        }
    }
    let machines = MACHINES * history;
    for at in 0..machines {
        let id = format!("mch_{at:020x}");
        let mut machine = proto::Placed {
            id: id.clone(),
            name: format!("machine-{at}"),
            on: Some(String::from(WORKERS[at % WORKERS.len()])),
            shape: Some(model::Shape {
                cpus: 2,
                memory: 4 << 30,
                devices: vec![
                    block("boot", &format!("dsk_{:020x}", 2 * at)),
                    block("data", &format!("dsk_{:020x}", 2 * at + 1)),
                ],
                ..Default::default()
            }),
            ..Default::default()
        };
        machine.set_phase(Phase::Running);
        machine.set_wanted(Phase::Running);
        held::put(&mut state, machine);
        let layers: Vec<String> = (0..MACHINE_REGION_LAYERS)
            .map(|step| format!("mem_{at:012x}{step:08x}"))
            .collect();
        memory_layers.extend(layers.iter().cloned());
        regions.push(proto::MachineRegion {
            machine: id,
            at: 0,
            size: 4 << 30,
            layers,
        });
    }
    let (mut points, mut taken) = (Vec::new(), Vec::new());
    for at in 0..POINTS * history {
        let id = format!("pnt_{at:020x}");
        let of = &held::machine(&state, at % machines);
        let disks: Vec<String> = blocks(of.shape.as_ref())
            .map(|block| block.disk.clone())
            .collect();
        let memory = format!("mem_p{at:011x}00000000");
        memory_layers.push(memory.clone());
        taken.push(proto::PointTaken {
            point: id.clone(),
            taken: Some(proto::Taken {
                memory: vec![proto::MemoryRegion {
                    at: 0,
                    size: 4 << 30,
                    layers: vec![memory],
                }],
                disks: disks
                    .iter()
                    .zip(["boot", "data"])
                    .map(|(volume, name)| proto::TakenDisk {
                        top: String::new(),
                        name: String::from(name),
                        volume: volume.clone(),
                    })
                    .collect(),
            }),
            kept: true,
            machine: of.id.clone(),
        });
        points.push(model::Point {
            id,
            of: of.id.clone(),
            ready: true,
            name: format!("point-{at}"),
            disks: disks
                .iter()
                .zip(["boot", "data"])
                .map(|(disk, name)| model::PointDisk {
                    name: String::from(name),
                    disk: disk.clone(),
                })
                .collect(),
            ..Default::default()
        });
    }
    let mut sealed: Vec<Option<proto::StoredLayerName>> = Vec::new();
    for layer in &disk_layers {
        assert!(
            state
                .put::<crate::state::Layers>(proto::StoredLayer {
                    layer: named(Name::Disk(layer.clone())),
                    whole: true,
                    here: vec![String::from(WORKERS[0])],
                })
                .is_ok_and(|before| before.is_none())
        );
        sealed.extend((0..SEALED_PER_DISK_LAYER).map(|_| named(Name::Disk(layer.clone()))));
    }
    for layer in &memory_layers {
        assert!(
            state
                .put::<crate::state::Layers>(proto::StoredLayer {
                    layer: named(Name::Memory(layer.clone())),
                    whole: true,
                    here: vec![String::from(WORKERS[0])],
                })
                .is_ok_and(|before| before.is_none())
        );
        sealed.extend((0..SEALED_PER_MEMORY_LAYER).map(|_| named(Name::Memory(layer.clone()))));
    }
    sealed.extend(
        points
            .iter()
            .map(|point: &model::Point| named(Name::State(point.id.clone()))),
    );
    let mut places = Vec::new();
    let segments = (SEGMENTS * pool).max(sealed.len());
    let mut sealed = sealed.into_iter();
    for at in 0..segments {
        let on = POOLS[at % POOLS.len()];
        let r#use = match sealed.next() {
            Some(layer) => Use::Sealed(proto::segment::Sealed { layer }),
            None => Use::Free(proto::segment::Free {}),
        };
        places.push(proto::Segment {
            on: String::from(on),
            at: (at / POOLS.len()) as u64 * SEGMENT,
            r#use: Some(r#use),
        });
    }
    let mut state = crate::state::points::holding_in(state, points, taken).with_places(places);
    drop(state.take_touched());
    for image in images {
        let Ok(_) = state.put::<crate::state::Images>(image);
    }
    state.put_regions(regions);
    state
}

/// The fastest and the median of `work` over enough runs to fill `budget`,
/// at least five.
fn median(budget: Duration, mut work: impl FnMut()) -> (Duration, Duration) {
    let mut runs = Vec::new();
    let began = Instant::now();
    while runs.len() < 5 || (began.elapsed() < budget && runs.len() < 1_000) {
        let at = Instant::now();
        work();
        runs.push(at.elapsed());
    }
    runs.sort();
    (runs[0], runs[runs.len() / 2])
}

fn micros(duration: Duration) -> String {
    format!("{:.0}", duration.as_secs_f64() * 1e6)
}

fn shapes() -> Vec<(usize, usize)> {
    std::env::var("VIRTAX_MEASURE_SHAPES")
        .unwrap_or_else(|_| String::from("1x1,10x1,1x10,10x10"))
        .split(',')
        .filter_map(|shape| {
            let (history, pool) = shape.trim().split_once('x')?;
            Some((history.parse().ok()?, pool.parse().ok()?))
        })
        .collect()
}

#[test]
#[ignore = "a measurement: run it in release with --ignored --nocapture"]
fn measure_apply_against_the_state_s_size() {
    let budget = Duration::from_millis(
        std::env::var("VIRTAX_MEASURE_MS")
            .ok()
            .and_then(|ms| ms.parse().ok())
            .unwrap_or(400),
    );
    let noop = || proto::Change {
        change: Some(Change::LeaderElected(Default::default())),
    };
    println!(
        "shape (history x pool): encoded bytes, volumes, layers over all chains, layers, points, taken, segments; then microseconds, fastest and median"
    );
    for (history, pool) in shapes() {
        let mut state = generated(history, pool);
        assert!(matches!(apply_to(&mut state, noop()), Outcome::Done(_)));
        let encoded = state.encode_to_vec();
        let chains: usize = crate::apply::listed_volumes(&state)
            .into_iter()
            .map(|volume| volume.chain.len())
            .sum();
        println!(
            "\n{history}x{pool}: {} bytes, {} volumes, {chains} chain layers, {} layers, {} points, {} taken, {} segments",
            encoded.len(),
            state.table::<crate::state::Volumes>().len(),
            state.table::<crate::state::Layers>().len(),
            state.table::<Points>().len(),
            state.table::<Taken>().len(),
            state.segments().len(),
        );
        let mut rows: Vec<(String, (Duration, Duration))> = vec![(
            String::from("apply, a change that does nothing (all passes)"),
            median(budget, || {
                apply_to(&mut state, noop());
            }),
        )];
        for (name, pass) in SETTLE {
            rows.push((
                format!("  pass {name}"),
                median(budget, || pass(&mut state)),
            ));
        }
        rows.push((
            String::from("clone of the state (publish)"),
            median(budget, || drop(std::hint::black_box(state.clone()))),
        ));
        rows.push((
            String::from("encode of the state (keep, snapshot)"),
            median(budget, || drop(std::hint::black_box(state.encode_to_vec()))),
        ));
        rows.push((
            String::from("decode of the state (open, install)"),
            median(budget, || {
                drop(std::hint::black_box(
                    crate::state::State::decode(&encoded).expect("the state decodes"),
                ))
            }),
        ));
        for (name, (fastest, middle)) in rows {
            println!("  {name:<48} {:>9} {:>9}", micros(fastest), micros(middle));
        }
    }
}
