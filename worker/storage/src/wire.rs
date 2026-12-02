use virtax_host_module::MemoryLayerName;
use virtax_machine::VolumeName;

use crate::engine::{
    AnyLayer, Chain, LayerName, LocalLayer, NoSuchLayer, NoSuchPoint, NoSuchVolume, NodeName,
    PointId, PoolFull, PoolName, SeenFile, Segment, Told, Use, Volume,
};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the worker sent a message that cannot be read: {0}")]
pub struct Unreadable(pub &'static str);

pub fn volume_name(name: String) -> Result<VolumeName, Unreadable> {
    match name.is_empty() {
        true => Err(Unreadable("a volume without a name")),
        false => Ok(VolumeName::from(name)),
    }
}

fn node_name(name: String) -> Result<NodeName, Unreadable> {
    match name.is_empty() {
        true => Err(Unreadable("a worker without a name")),
        false => Ok(NodeName::from(name)),
    }
}

pub fn layer_name(name: String) -> Result<LayerName, Unreadable> {
    match name.is_empty() {
        true => Err(Unreadable("a layer without a name")),
        false => Ok(LayerName::from(name)),
    }
}

pub fn point_id(name: String) -> Result<PointId, Unreadable> {
    match name.is_empty() {
        true => Err(Unreadable("a point without an id")),
        false => Ok(PointId::from(name)),
    }
}

pub fn memory_layer_name(name: String) -> Result<MemoryLayerName, Unreadable> {
    MemoryLayerName::try_from(name).map_err(|_| Unreadable("a layer of memory with a bad name"))
}

fn any_layer(layer: Option<crate::AnyLayer>) -> Result<AnyLayer, Unreadable> {
    match layer.and_then(|layer| layer.kind) {
        Some(crate::any_layer::Kind::Disk(name)) => layer_name(name).map(AnyLayer::Disk),
        Some(crate::any_layer::Kind::Memory(name)) => memory_layer_name(name).map(AnyLayer::Memory),
        Some(crate::any_layer::Kind::State(point)) => point_id(point).map(AnyLayer::State),
        None => Err(Unreadable(
            "a layer that is neither a disk's, memory nor a point's state",
        )),
    }
}

pub fn any_layer_out(layer: &AnyLayer) -> crate::AnyLayer {
    crate::AnyLayer {
        kind: Some(match layer {
            AnyLayer::Disk(name) => crate::any_layer::Kind::Disk(name.as_str().to_owned()),
            AnyLayer::Memory(name) => crate::any_layer::Kind::Memory(name.as_str().to_owned()),
            AnyLayer::State(point) => crate::any_layer::Kind::State(point.as_str().to_owned()),
        }),
    }
}

fn local_layer(layer: crate::AnyLayer) -> Result<LocalLayer, Unreadable> {
    match any_layer(Some(layer))? {
        AnyLayer::Disk(name) => Ok(LocalLayer::Disk(name)),
        AnyLayer::Memory(name) => Ok(LocalLayer::Memory(name)),
        AnyLayer::State(_) => Err(Unreadable(
            "a point's state, which this worker keeps nothing of on its own disk",
        )),
    }
}

pub fn local_layer_out(layer: &LocalLayer) -> crate::AnyLayer {
    crate::AnyLayer {
        kind: Some(match layer {
            LocalLayer::Disk(name) => crate::any_layer::Kind::Disk(name.as_str().to_owned()),
            LocalLayer::Memory(name) => crate::any_layer::Kind::Memory(name.as_str().to_owned()),
        }),
    }
}

pub fn segment(segment: crate::Segment) -> Result<Segment, Unreadable> {
    let used = match segment.r#use {
        Some(crate::segment::Use::Free(_)) => Use::Free,
        Some(crate::segment::Use::Held(held)) => Use::Held {
            by: node_name(held.by)?,
            layer: any_layer(held.layer)?,
        },
        Some(crate::segment::Use::Sealed(sealed)) => Use::Sealed {
            layer: any_layer(sealed.layer)?,
        },
        None => {
            return Err(Unreadable(
                "a segment that is neither free, held nor sealed",
            ));
        }
    };
    if segment.on.is_empty() {
        return Err(Unreadable("a segment on no pool volume"));
    }
    Ok(Segment {
        on: PoolName::from(segment.on),
        at: segment.at,
        usage: used,
    })
}

pub fn segments(segments: Vec<crate::Segment>) -> Result<Vec<Segment>, Unreadable> {
    segments.into_iter().map(segment).collect()
}

pub fn volume(volume: crate::Volume) -> Result<Volume, Unreadable> {
    let mut frozen = Vec::new();
    let mut live = None;
    for layer in volume.chain {
        if live.is_some() {
            return Err(Unreadable("a layer above the live layer"));
        }
        let name = layer_name(layer.layer)?;
        match crate::layer::Is::try_from(layer.is) {
            Ok(crate::layer::Is::Frozen) => frozen.push(name),
            Ok(crate::layer::Is::Live) => live = Some(name),
            Err(_) => return Err(Unreadable("a layer that is neither frozen nor live")),
        }
    }
    Ok(Volume {
        name: volume_name(volume.name)?,
        size: volume.size,
        chain: Chain { frozen, live },
        open: volume.open.map(node_name).transpose()?,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Volume,
    Segment,
    Layer,
    State,
}

pub fn asked_kind(ask: &crate::asked::Ask) -> Kind {
    match ask {
        crate::asked::Ask::Volume(_) => Kind::Volume,
        crate::asked::Ask::Segment(_) => Kind::Segment,
        crate::asked::Ask::Layer(_) => Kind::Layer,
        crate::asked::Ask::State(_) => Kind::State,
    }
}

pub fn answered_kind(to: &crate::answered::To) -> Kind {
    match to {
        crate::answered::To::Volume(_) | crate::answered::To::Missing(_) => Kind::Volume,
        crate::answered::To::Segment(_) | crate::answered::To::None(_) => Kind::Segment,
        crate::answered::To::Layer(_) | crate::answered::To::MissingLayer(_) => Kind::Layer,
        crate::answered::To::State(_) | crate::answered::To::MissingPoint(_) => Kind::State,
    }
}

pub fn volume_answer(
    to: crate::answered::To,
) -> Result<Result<(Volume, Vec<Segment>), NoSuchVolume>, Unreadable> {
    match to {
        crate::answered::To::Volume(answer) => Ok(Ok((
            volume(
                answer
                    .volume
                    .ok_or(Unreadable("a volume answer without a volume"))?,
            )?,
            segments(answer.segments)?,
        ))),
        crate::answered::To::Missing(missing) => Ok(Err(NoSuchVolume {
            volume: volume_name(missing.volume)?,
        })),
        _ => Err(Unreadable("not an answer about a volume")),
    }
}

pub fn segment_answer(to: crate::answered::To) -> Result<Result<Segment, PoolFull>, Unreadable> {
    match to {
        crate::answered::To::Segment(answer) => {
            Ok(Ok(segment(answer.segment.ok_or(Unreadable(
                "a segment answer without a segment",
            ))?)?))
        }
        crate::answered::To::None(_) => Ok(Err(PoolFull)),
        _ => Err(Unreadable("not an answer about a segment")),
    }
}

pub fn layer_answer(
    to: crate::answered::To,
) -> Result<Result<Vec<Segment>, NoSuchLayer>, Unreadable> {
    match to {
        crate::answered::To::Layer(answer) => Ok(Ok(segments(answer.segments)?)),
        crate::answered::To::MissingLayer(missing) => Ok(Err(NoSuchLayer {
            layer: memory_layer_name(missing.layer)?,
        })),
        _ => Err(Unreadable("not an answer about a layer of memory")),
    }
}

pub fn state_answer(
    to: crate::answered::To,
) -> Result<Result<Vec<Segment>, NoSuchPoint>, Unreadable> {
    match to {
        crate::answered::To::State(answer) => Ok(Ok(segments(answer.segments)?)),
        crate::answered::To::MissingPoint(missing) => Ok(Err(NoSuchPoint {
            point: point_id(missing.point)?,
        })),
        _ => Err(Unreadable("not an answer about a point's state")),
    }
}

pub fn seen_out(seen: &SeenFile) -> crate::Seen {
    crate::Seen {
        assets: seen.assets.clone(),
        file: seen.file.display().to_string(),
    }
}

pub fn seen_in(seen: crate::Seen) -> SeenFile {
    SeenFile {
        assets: seen.assets,
        file: seen.file.into(),
    }
}

pub fn told(told: &Told) -> crate::Told {
    crate::Told {
        told: Some(match told {
            Told::Warm(volume) => crate::told::Told::Warm(crate::TellWarm {
                volume: volume.as_str().to_owned(),
            }),
            Told::Kept(point) => crate::told::Told::Kept(crate::TellKept {
                point: point.as_str().to_owned(),
            }),
            Told::Fetched { point, state, seen } => {
                crate::told::Told::Fetched(crate::TellFetched {
                    point: point.as_str().to_owned(),
                    state: state.clone(),
                    seen: seen.as_ref().map(seen_out),
                })
            }
            Told::Dropped(volume) => crate::told::Told::Dropped(crate::TellDropped {
                volume: volume.as_str().to_owned(),
            }),
            Told::Frozen { volume, live } => crate::told::Told::Frozen(crate::TellFrozen {
                volume: volume.as_str().to_owned(),
                live: live.as_str().to_owned(),
            }),
            Told::Pushed { layer, through } => crate::told::Told::Pushed(crate::TellPushed {
                layer: layer.as_str().to_owned(),
                through: *through,
            }),
            Told::Whole(layer) => crate::told::Told::Whole(crate::TellWhole {
                layer: Some(any_layer_out(layer)),
            }),
            Told::Here(layer) => crate::told::Told::Here(crate::TellHere {
                layer: layer.as_str().to_owned(),
            }),
            Told::Local(layers) => crate::told::Told::Local(crate::TellLocal {
                layers: layers.iter().map(local_layer_out).collect(),
            }),
            Told::Waiting(volumes) => crate::told::Told::Waiting(crate::TellWaiting {
                volumes: volumes
                    .iter()
                    .map(|volume| volume.as_str().to_owned())
                    .collect(),
            }),
            Told::Saving { layer, saved, of } => crate::told::Told::Saving(crate::TellSaving {
                layer: layer.as_str().to_owned(),
                saved: *saved,
                of: *of,
            }),
            Told::Disk(usage) => crate::told::Told::Disk(crate::TellDisk {
                size: usage.size,
                used: usage.used,
                unpushed: usage.unpushed,
                cached: usage.cached,
            }),
            Told::GivenBack { layer, segments } => {
                crate::told::Told::GivenBack(crate::TellGivenBack {
                    layer: layer.as_str().to_owned(),
                    segments: segments
                        .iter()
                        .map(|(on, at)| crate::Segment {
                            on: on.as_str().to_owned(),
                            at: *at,
                            r#use: None,
                        })
                        .collect(),
                })
            }
        }),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Order {
    Warm(VolumeName),
    Freeze {
        volume: VolumeName,
        live: LayerName,
    },
    Save(MemoryLayerName),
    Bring(Vec<MemoryLayerName>),
    Keep {
        point: PointId,
        state: Vec<u8>,
        seen: Option<SeenFile>,
    },
    Fetch {
        point: PointId,
        seen: bool,
    },
    Drop(VolumeName),
    Grow {
        volume: VolumeName,
        size: u64,
    },
    Forget(Vec<LocalLayer>),
    Local,
}

pub fn order(ordered: crate::Ordered) -> Result<Order, Unreadable> {
    match ordered.order {
        Some(crate::ordered::Order::Warm(warm)) => volume_name(warm.volume).map(Order::Warm),
        Some(crate::ordered::Order::Freeze(freeze)) => Ok(Order::Freeze {
            volume: volume_name(freeze.volume)?,
            live: layer_name(freeze.live)?,
        }),
        Some(crate::ordered::Order::Save(save)) => memory_layer_name(save.layer).map(Order::Save),
        Some(crate::ordered::Order::Bring(bring)) => bring
            .layers
            .into_iter()
            .map(memory_layer_name)
            .collect::<Result<_, _>>()
            .map(Order::Bring),
        Some(crate::ordered::Order::Keep(keep)) => Ok(Order::Keep {
            point: point_id(keep.point)?,
            state: keep.state,
            seen: keep.seen.map(seen_in),
        }),
        Some(crate::ordered::Order::Fetch(fetch)) => Ok(Order::Fetch {
            point: point_id(fetch.point)?,
            seen: fetch.seen,
        }),
        Some(crate::ordered::Order::Drop(drop)) => volume_name(drop.volume).map(Order::Drop),
        Some(crate::ordered::Order::Forget(forget)) => forget
            .layers
            .into_iter()
            .map(local_layer)
            .collect::<Result<_, _>>()
            .map(Order::Forget),
        Some(crate::ordered::Order::Local(crate::OrderLocal {})) => Ok(Order::Local),
        Some(crate::ordered::Order::Grow(grow)) => Ok(Order::Grow {
            volume: volume_name(grow.volume)?,
            size: grow.size,
        }),
        None => Err(Unreadable("an order of no kind")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept() -> Vec<LocalLayer> {
        vec![
            LocalLayer::Disk(LayerName::from("v-0")),
            LocalLayer::Memory(MemoryLayerName::try_from("m-1").expect("a name")),
        ]
    }

    #[test]
    fn the_local_layers_and_the_orders_about_them_cross_the_wire_whole() {
        let crate::told::Told::Local(local) = told(&Told::Local(kept())).told.expect("a tell")
        else {
            panic!("told local");
        };
        let forget = crate::Ordered {
            order: Some(crate::ordered::Order::Forget(crate::OrderForget {
                layers: local.layers,
            })),
            trace: None,
        };
        assert_eq!(order(forget), Ok(Order::Forget(kept())));
        let local = crate::Ordered {
            order: Some(crate::ordered::Order::Local(crate::OrderLocal {})),
            trace: None,
        };
        assert_eq!(order(local), Ok(Order::Local));
        let state = crate::Ordered {
            order: Some(crate::ordered::Order::Forget(crate::OrderForget {
                layers: vec![any_layer_out(&AnyLayer::State(PointId::from("p1")))],
            })),
            trace: None,
        };
        assert!(order(state).is_err());
    }
}
