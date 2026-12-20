use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use virtax_storage as wire;

use crate::names::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stretch {
    pub on: PoolVolumeName,
    pub from: u64,
    pub to: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placed {
    pub on: PoolVolumeName,
    pub at: u64,
    pub by: NodeName,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerIs {
    Live { pushed: u64 },
    Frozen { whole: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layer {
    pub is: LayerIs,
    pub segments: Vec<Placed>,
}

impl Layer {
    pub fn is_whole(&self) -> bool {
        matches!(self.is, LayerIs::Frozen { whole: true })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Volume {
    pub size: u64,
    pub frozen: Vec<LayerName>,
    pub live: Option<LayerName>,
    pub open: Option<NodeName>,
}

impl Volume {
    pub fn depth(&self) -> usize {
        self.frozen.len() + usize::from(self.live.is_some())
    }

    pub fn chain(&self) -> impl Iterator<Item = &LayerName> {
        self.frozen.iter().chain(&self.live)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLayer {
    pub size: u64,
    pub segments: Vec<Placed>,
    pub whole: bool,
    pub here: BTreeSet<NodeName>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disk {
    pub name: BlockName,
    pub volume: VolumeName,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shape {
    pub cpus: u32,
    pub memory: u64,
    pub boot: BlockName,
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved(pub Vec<u8>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kept {
    ForCallers,
    ForTheMachineAlone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    pub at: u64,
    pub size: u64,
    pub layers: Vec<MemoryLayerName>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Point {
    pub of: MachineId,
    pub taken_on: NodeName,
    pub kept_for: Kept,
    pub shape: Shape,
    pub memory: Vec<Region>,
    pub disks: Vec<Disk>,
    pub kept: bool,
    pub segments: Vec<Placed>,
}

impl Point {
    pub fn layers(&self) -> impl Iterator<Item = &MemoryLayerName> {
        self.memory.iter().flat_map(|region| &region.layers)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MachineIs {
    Running {
        on: NodeName,
        region: RegionName,
        under: Vec<MemoryLayerName>,
        own: MemoryLayerName,
    },
    Hibernated {
        point: PointId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    pub shape: Shape,
    pub disks: Vec<Disk>,
    pub is: MachineIs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub segment: u64,
    pub pools: Vec<Stretch>,
    pub counter: u64,
    pub volumes: BTreeMap<VolumeName, Volume>,
    pub layers: BTreeMap<LayerName, Layer>,
    pub memory: BTreeMap<MemoryLayerName, MemoryLayer>,
    pub points: BTreeMap<PointId, Point>,
    pub machines: BTreeMap<MachineId, Machine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnyLayer {
    Disk(LayerName),
    Memory(MemoryLayerName),
    State(PointId),
}

impl std::fmt::Display for AnyLayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disk(layer) => write!(f, "disk layer {layer}"),
            Self::Memory(layer) => write!(f, "memory layer {layer}"),
            Self::State(point) => write!(f, "the state of point {point}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("no such volume {0}")]
    NoSuchVolume(VolumeName),
    #[error("no such layer {0}")]
    NoSuchLayer(LayerName),
    #[error("no such layer of memory {0}")]
    NoSuchMemoryLayer(MemoryLayerName),
    #[error("no such point {0}")]
    NoSuchPoint(PointId),
    #[error("{0} exists already")]
    Exists(String),
    #[error("the pool has no free segment")]
    PoolFull,
    #[error("{0}")]
    Wrong(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Frozen { volume: VolumeName, live: LayerName },
    Pushed { layer: LayerName, through: u64 },
    Whole(AnyLayer),
    Here(MemoryLayerName),
    Kept(PointId),
}

impl Record {
    pub fn new(segment: u64, pools: Vec<Stretch>) -> Self {
        Self {
            segment,
            pools,
            counter: 0,
            volumes: BTreeMap::new(),
            layers: BTreeMap::new(),
            memory: BTreeMap::new(),
            points: BTreeMap::new(),
            machines: BTreeMap::new(),
        }
    }

    pub fn fresh_layer(&mut self, of: &str) -> LayerName {
        self.counter += 1;
        LayerName(format!("{of}.{}", self.counter))
    }

    pub fn fresh_memory_layer(&mut self) -> MemoryLayerName {
        self.counter += 1;
        MemoryLayerName(format!("memory.{}", self.counter))
    }

    pub fn add_frozen(&mut self, layer: LayerName) -> Result<(), Refused> {
        match self.layers.contains_key(&layer) {
            true => Err(Refused::Exists(format!("layer {layer}"))),
            false => {
                self.layers.insert(
                    layer,
                    Layer {
                        is: LayerIs::Frozen { whole: false },
                        segments: Vec::new(),
                    },
                );
                Ok(())
            }
        }
    }

    pub fn add_volume(
        &mut self,
        name: VolumeName,
        size: u64,
        over: &[LayerName],
    ) -> Result<LayerName, Refused> {
        if self.volumes.contains_key(&name) {
            return Err(Refused::Exists(format!("volume {name}")));
        }
        if let Some(missing) = over.iter().find(|layer| !self.layers.contains_key(*layer)) {
            return Err(Refused::NoSuchLayer(missing.clone()));
        }
        let live = self.fresh_layer(&name.0);
        self.layers.insert(
            live.clone(),
            Layer {
                is: LayerIs::Live { pushed: 0 },
                segments: Vec::new(),
            },
        );
        self.volumes.insert(
            name,
            Volume {
                size,
                frozen: over.to_vec(),
                live: Some(live.clone()),
                open: None,
            },
        );
        Ok(live)
    }

    pub fn copied(&mut self, from: &VolumeName, as_: VolumeName) -> Result<LayerName, Refused> {
        let source = self
            .volumes
            .get(from)
            .ok_or_else(|| Refused::NoSuchVolume(from.clone()))?;
        if source.live.is_some() {
            return Err(Refused::Wrong(format!(
                "{from} has a live layer: only a frozen disk is copied"
            )));
        }
        let (size, over) = (source.size, source.frozen.clone());
        self.add_volume(as_, size, &over)
    }

    pub fn frozen_disk(&mut self, of: &VolumeName, as_: VolumeName) -> Result<(), Refused> {
        let source = self
            .volumes
            .get(of)
            .ok_or_else(|| Refused::NoSuchVolume(of.clone()))?;
        let disk = Volume {
            size: source.size,
            frozen: source.frozen.clone(),
            live: None,
            open: None,
        };
        match self.volumes.contains_key(&as_) {
            true => Err(Refused::Exists(format!("volume {as_}"))),
            false => {
                self.volumes.insert(as_, disk);
                Ok(())
            }
        }
    }

    fn used(&self) -> BTreeSet<(&PoolVolumeName, u64)> {
        self.layers
            .values()
            .flat_map(|layer| &layer.segments)
            .chain(self.memory.values().flat_map(|layer| &layer.segments))
            .chain(self.points.values().flat_map(|point| &point.segments))
            .map(|placed| (&placed.on, placed.at))
            .collect()
    }

    fn free(&self) -> Option<(PoolVolumeName, u64)> {
        let used = self.used();
        self.pools.iter().find_map(|stretch| {
            let first = stretch.from.next_multiple_of(self.segment);
            (0..)
                .map(|index| first + index * self.segment)
                .take_while(|at| at + self.segment <= stretch.to)
                .find(|at| !used.contains(&(&stretch.on, *at)))
                .map(|at| (stretch.on.clone(), at))
        })
    }

    /// How many segments of the pool no layer, memory or point holds.
    pub fn free_segments(&self) -> u64 {
        let used = self.used();
        self.pools
            .iter()
            .map(|stretch| {
                let first = stretch.from.next_multiple_of(self.segment);
                (0..)
                    .map(|index| first + index * self.segment)
                    .take_while(|at| at + self.segment <= stretch.to)
                    .filter(|at| !used.contains(&(&stretch.on, *at)))
                    .count() as u64
            })
            .sum()
    }

    pub fn grant(&mut self, layer: &AnyLayer, by: &NodeName) -> Result<Placed, Refused> {
        let (on, at) = self.free().ok_or(Refused::PoolFull)?;
        let placed = Placed {
            on,
            at,
            by: by.clone(),
        };
        let segments = match layer {
            AnyLayer::Disk(name) => {
                &mut self
                    .layers
                    .get_mut(name)
                    .ok_or_else(|| Refused::NoSuchLayer(name.clone()))?
                    .segments
            }
            AnyLayer::Memory(name) => {
                &mut self
                    .memory
                    .get_mut(name)
                    .ok_or_else(|| Refused::NoSuchMemoryLayer(name.clone()))?
                    .segments
            }
            AnyLayer::State(point) => {
                &mut self
                    .points
                    .get_mut(point)
                    .ok_or_else(|| Refused::NoSuchPoint(point.clone()))?
                    .segments
            }
        };
        segments.push(placed.clone());
        Ok(placed)
    }

    pub fn volume(&self, name: &VolumeName) -> Result<(wire::Volume, Vec<wire::Segment>), Refused> {
        let volume = self
            .volumes
            .get(name)
            .ok_or_else(|| Refused::NoSuchVolume(name.clone()))?;
        let chain = volume
            .frozen
            .iter()
            .map(|layer| wire::Layer {
                layer: layer.0.clone(),
                is: wire::layer::Is::Frozen.into(),
            })
            .chain(volume.live.iter().map(|layer| wire::Layer {
                layer: layer.0.clone(),
                is: wire::layer::Is::Live.into(),
            }))
            .collect();
        let segments = volume
            .chain()
            .filter_map(|name| self.layers.get(name).map(|layer| (name, layer)))
            .flat_map(|(name, layer)| {
                layer
                    .segments
                    .iter()
                    .map(move |placed| segment(placed, wire_disk(name), layer.is_whole()))
            })
            .collect();
        Ok((
            wire::Volume {
                name: name.0.clone(),
                size: volume.size,
                chain,
                open: volume.open.as_ref().map(|node| node.0.clone()),
                left: None,
            },
            segments,
        ))
    }

    pub fn memory_layer(&self, name: &MemoryLayerName) -> Result<Vec<wire::Segment>, Refused> {
        let layer = self
            .memory
            .get(name)
            .ok_or_else(|| Refused::NoSuchMemoryLayer(name.clone()))?;
        Ok(layer
            .segments
            .iter()
            .map(|placed| segment(placed, wire_memory(name), layer.whole))
            .collect())
    }

    /// Every layer, layer of memory and point's state the record has at
    /// `on:at`, held or sealed.
    pub fn at_place(&self, on: &PoolVolumeName, at: u64) -> Vec<wire::Segment> {
        let here = |placed: &&Placed| placed.on == *on && placed.at == at;
        let disks = self.layers.iter().flat_map(|(name, layer)| {
            layer
                .segments
                .iter()
                .filter(here)
                .map(|placed| segment(placed, wire_disk(name), layer.is_whole()))
        });
        let memory = self.memory.iter().flat_map(|(name, layer)| {
            layer
                .segments
                .iter()
                .filter(here)
                .map(|placed| segment(placed, wire_memory(name), layer.whole))
        });
        let points = self.points.iter().flat_map(|(point, found)| {
            found
                .segments
                .iter()
                .filter(here)
                .map(|placed| segment(placed, wire_state(point), found.kept))
        });
        disks.chain(memory).chain(points).collect()
    }

    pub fn state_segments(&self, point: &PointId) -> Result<Vec<wire::Segment>, Refused> {
        let found = self
            .points
            .get(point)
            .ok_or_else(|| Refused::NoSuchPoint(point.clone()))?;
        Ok(found
            .segments
            .iter()
            .map(|placed| segment(placed, wire_state(point), found.kept))
            .collect())
    }

    pub fn told(&mut self, change: &Change, by: &NodeName) -> Result<(), Refused> {
        match change {
            Change::Frozen { volume, live } => {
                let found = self
                    .volumes
                    .get_mut(volume)
                    .ok_or_else(|| Refused::NoSuchVolume(volume.clone()))?;
                if found.live.as_ref() == Some(live) {
                    return Ok(());
                }
                let old = found
                    .live
                    .replace(live.clone())
                    .ok_or_else(|| Refused::Wrong(format!("{volume} had no live layer")))?;
                found.frozen.push(old.clone());
                if let Some(layer) = self.layers.get_mut(&old) {
                    layer.is = LayerIs::Frozen { whole: false };
                }
                self.layers.entry(live.clone()).or_insert_with(|| Layer {
                    is: LayerIs::Live { pushed: 0 },
                    segments: Vec::new(),
                });
                Ok(())
            }
            Change::Pushed { layer, through } => {
                let found = self
                    .layers
                    .get_mut(layer)
                    .ok_or_else(|| Refused::NoSuchLayer(layer.clone()))?;
                match &mut found.is {
                    LayerIs::Live { pushed } => {
                        *pushed = (*pushed).max(*through);
                        Ok(())
                    }
                    LayerIs::Frozen { .. } => Ok(()),
                }
            }
            Change::Whole(AnyLayer::Disk(layer)) => {
                let found = self
                    .layers
                    .get_mut(layer)
                    .ok_or_else(|| Refused::NoSuchLayer(layer.clone()))?;
                found.is = LayerIs::Frozen { whole: true };
                Ok(())
            }
            Change::Whole(AnyLayer::Memory(layer)) => {
                self.memory
                    .get_mut(layer)
                    .ok_or_else(|| Refused::NoSuchMemoryLayer(layer.clone()))?
                    .whole = true;
                Ok(())
            }
            Change::Here(layer) => {
                self.memory
                    .get_mut(layer)
                    .ok_or_else(|| Refused::NoSuchMemoryLayer(layer.clone()))?
                    .here
                    .insert(by.clone());
                Ok(())
            }
            Change::Kept(point) | Change::Whole(AnyLayer::State(point)) => {
                self.points
                    .get_mut(point)
                    .ok_or_else(|| Refused::NoSuchPoint(point.clone()))?
                    .kept = true;
                Ok(())
            }
        }
    }

    pub fn is_ready(&self, point: &Point) -> bool {
        let memory = point
            .layers()
            .all(|layer| self.memory.get(layer).is_some_and(|layer| layer.whole));
        let disks = point.disks.iter().all(|disk| {
            self.volumes.get(&disk.volume).is_some_and(|volume| {
                volume
                    .chain()
                    .all(|layer| self.layers.get(layer).is_some_and(Layer::is_whole))
            })
        });
        memory && disks && point.kept
    }

    pub fn in_points(&self, layer: &MemoryLayerName) -> bool {
        self.points
            .values()
            .any(|point| point.layers().any(|held| held == layer))
    }

    pub fn load(path: &Path) -> anyhow::Result<Self> {
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    }

    pub fn store(&self, path: &Path) -> anyhow::Result<()> {
        let temporary = PathBuf::from(format!("{}.new", path.display()));
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)?;
        Ok(())
    }
}

fn wire_disk(name: &LayerName) -> wire::AnyLayer {
    wire::AnyLayer {
        kind: Some(wire::any_layer::Kind::Disk(name.0.clone())),
    }
}

fn wire_memory(name: &MemoryLayerName) -> wire::AnyLayer {
    wire::AnyLayer {
        kind: Some(wire::any_layer::Kind::Memory(name.0.clone())),
    }
}

fn wire_state(point: &PointId) -> wire::AnyLayer {
    wire::AnyLayer {
        kind: Some(wire::any_layer::Kind::State(point.0.clone())),
    }
}

pub fn wire_layer(layer: &AnyLayer) -> wire::AnyLayer {
    match layer {
        AnyLayer::Disk(name) => wire_disk(name),
        AnyLayer::Memory(name) => wire_memory(name),
        AnyLayer::State(point) => wire_state(point),
    }
}

pub fn segment(placed: &Placed, layer: wire::AnyLayer, sealed: bool) -> wire::Segment {
    wire::Segment {
        on: placed.on.0.clone(),
        at: placed.at,
        r#use: Some(match sealed {
            true => wire::segment::Use::Sealed(wire::Sealed { layer: Some(layer) }),
            false => wire::segment::Use::Held(wire::Held {
                by: placed.by.0.clone(),
                layer: Some(layer),
            }),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    fn record() -> Record {
        Record::new(
            64 * MIB,
            vec![
                Stretch {
                    on: "one".into(),
                    from: 0,
                    to: 128 * MIB,
                },
                Stretch {
                    on: "two".into(),
                    from: 10,
                    to: 200 * MIB,
                },
            ],
        )
    }

    fn node() -> NodeName {
        "worker".into()
    }

    #[test]
    fn segments_are_granted_in_order_until_the_pool_is_full() {
        let mut record = record();
        record.add_frozen("base".into()).unwrap();
        let layer = AnyLayer::Disk("base".into());
        let granted: Vec<_> = (0..5)
            .map(|_| {
                record
                    .grant(&layer, &node())
                    .map(|placed| (placed.on.0, placed.at))
            })
            .collect();
        assert_eq!(
            granted,
            vec![
                Ok(("one".into(), 0)),
                Ok(("one".into(), 64 * MIB)),
                Ok(("two".into(), 64 * MIB)),
                Ok(("two".into(), 128 * MIB)),
                Err(Refused::PoolFull),
            ]
        );
    }

    #[test]
    fn a_volume_answers_its_chain_and_the_segments_of_each_layer() {
        let mut record = record();
        record.add_frozen("base".into()).unwrap();
        record
            .grant(&AnyLayer::Disk("base".into()), &node())
            .unwrap();
        record
            .told(&Change::Whole(AnyLayer::Disk("base".into())), &node())
            .unwrap();
        let live = record
            .add_volume("root".into(), 256 * MIB, &["base".into()])
            .unwrap();
        record
            .grant(&AnyLayer::Disk(live.clone()), &node())
            .unwrap();
        let (volume, segments) = record.volume(&"root".into()).unwrap();
        assert_eq!(volume.size, 256 * MIB);
        assert_eq!(
            volume
                .chain
                .iter()
                .map(|layer| (layer.layer.as_str(), layer.is()))
                .collect::<Vec<_>>(),
            vec![
                ("base", wire::layer::Is::Frozen),
                (live.0.as_str(), wire::layer::Is::Live)
            ]
        );
        assert!(matches!(
            segments[0].r#use,
            Some(wire::segment::Use::Sealed(_))
        ));
        assert!(matches!(
            &segments[1].r#use,
            Some(wire::segment::Use::Held(held)) if held.by == "worker"
        ));
        assert_eq!(
            record.volume(&"nothing".into()),
            Err(Refused::NoSuchVolume("nothing".into()))
        );
    }

    #[test]
    fn a_freeze_puts_a_new_live_layer_on_top_and_a_copy_shares_the_frozen_ones() {
        let mut record = record();
        record.add_frozen("base".into()).unwrap();
        let first = record
            .add_volume("root".into(), MIB, &["base".into()])
            .unwrap();
        let next = record.fresh_layer("root");
        record
            .told(
                &Change::Frozen {
                    volume: "root".into(),
                    live: next.clone(),
                },
                &node(),
            )
            .unwrap();
        record
            .told(
                &Change::Frozen {
                    volume: "root".into(),
                    live: next.clone(),
                },
                &node(),
            )
            .unwrap();
        record.frozen_disk(&"root".into(), "point".into()).unwrap();
        let copy = record.copied(&"point".into(), "copy".into()).unwrap();
        let root = &record.volumes[&VolumeName::from("root")];
        assert_eq!(root.frozen, vec!["base".into(), first.clone()]);
        assert_eq!(root.live, Some(next));
        let copied = &record.volumes[&VolumeName::from("copy")];
        assert_eq!(copied.frozen, root.frozen);
        assert_eq!(copied.live, Some(copy));
        assert_eq!(copied.depth(), 3);
        assert!(record.copied(&"root".into(), "again".into()).is_err());
    }

    #[test]
    fn a_point_is_ready_once_its_state_its_memory_and_its_disks_are_in_the_pool() {
        let mut record = record();
        record.add_frozen("base".into()).unwrap();
        record.frozen_disk_from(&["base".into()], "disk".into());
        record.memory.insert(
            "own-1".into(),
            MemoryLayer {
                size: MIB,
                segments: Vec::new(),
                whole: false,
                here: BTreeSet::new(),
            },
        );
        let point = Point {
            of: "machine".into(),
            taken_on: node(),
            kept_for: Kept::ForCallers,
            shape: Shape {
                cpus: 1,
                memory: MIB,
                boot: "root".into(),
                address: "192.168.79.2".into(),
            },
            memory: vec![Region {
                at: 0,
                size: MIB,
                layers: vec!["own-1".into()],
            }],
            disks: vec![Disk {
                name: "root".into(),
                volume: "disk".into(),
            }],
            kept: false,
            segments: Vec::new(),
        };
        record.points.insert("p1".into(), point.clone());
        assert!(!record.is_ready(&point));
        record
            .told(&Change::Whole(AnyLayer::Memory("own-1".into())), &node())
            .unwrap();
        assert!(!record.is_ready(&point));
        record
            .told(&Change::Whole(AnyLayer::Disk("base".into())), &node())
            .unwrap();
        assert!(!record.is_ready(&record.points[&PointId::from("p1")]));
        let placed = record
            .grant(&AnyLayer::State("p1".into()), &node())
            .unwrap();
        assert!(matches!(
            record.state_segments(&"p1".into()).unwrap()[0].r#use,
            Some(wire::segment::Use::Held(_))
        ));
        record.told(&Change::Kept("p1".into()), &node()).unwrap();
        let kept = record.points[&PointId::from("p1")].clone();
        assert!(record.is_ready(&kept));
        assert_eq!(kept.segments, vec![placed.clone()]);
        assert!(matches!(
            record.state_segments(&"p1".into()).unwrap()[0].r#use,
            Some(wire::segment::Use::Sealed(_))
        ));
        assert_ne!(
            record
                .grant(&AnyLayer::Memory("own-1".into()), &node())
                .unwrap()
                .at,
            placed.at
        );
        let text = serde_json::to_string(&kept).unwrap();
        assert_eq!(serde_json::from_str::<Point>(&text).unwrap(), kept);
    }

    impl Record {
        fn frozen_disk_from(&mut self, layers: &[LayerName], name: VolumeName) {
            self.volumes.insert(
                name,
                Volume {
                    size: MIB,
                    frozen: layers.to_vec(),
                    live: None,
                    open: None,
                },
            );
        }
    }
}
