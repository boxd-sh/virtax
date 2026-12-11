use virtax_cluster::proto as cluster;
use virtax_machine::proto::Phase as Wire;

use crate::state::{AnyLayer, Change, Phase, Placed};

#[expect(
    clippy::large_enum_variant,
    reason = "a report is made and handed on at once, never kept in numbers"
)]
pub enum Reporting {
    Reported(cluster::Reported),
    Lacking(&'static str),
    Unreported,
}

fn phase(phase: Phase) -> Wire {
    match phase {
        Phase::Stopped => Wire::Stopped,
        Phase::Running => Wire::Running,
        Phase::Paused => Wire::Paused,
        Phase::Hibernated => Wire::Hibernated,
    }
}

pub(crate) fn layer(layer: &AnyLayer) -> Option<cluster::StoredLayerName> {
    use cluster::stored_layer_name::Name;
    Some(cluster::StoredLayerName {
        name: Some(match layer {
            AnyLayer::Disk(name) => Name::Disk(name.0.clone()),
            AnyLayer::Memory(name) => Name::Memory(name.0.clone()),
            AnyLayer::State(point) => Name::State(point.0.clone()),
        }),
    })
}

pub fn granted(segment: &Placed, to: &AnyLayer) -> Reporting {
    let Some(to) = layer(to) else {
        return Reporting::Lacking("a segment of a point's state");
    };
    Reporting::Reported(cluster::Reported {
        reported: Some(cluster::reported::Reported::Granted(
            cluster::reported::Granted {
                runs: Vec::new(),
                granted: Some(cluster::Segment {
                    on: segment.on.0.clone(),
                    at: segment.at,
                    r#use: Some(cluster::segment::Use::Held(cluster::segment::Held {
                        by: segment.by.0.clone(),
                        layer: Some(to.clone()),
                        ..Default::default()
                    })),
                }),
                to: Some(to),
                by: segment.by.0.clone(),
                also: Vec::new(),
            },
        )),
        ..Default::default()
    })
}

fn memory_region(region: &crate::state::Region) -> cluster::MemoryRegion {
    cluster::MemoryRegion {
        at: region.at,
        size: region.size,
        layers: region.layers.iter().map(|layer| layer.0.clone()).collect(),
    }
}

pub fn reporting(change: &Change) -> Reporting {
    use cluster::reported::Reported as R;
    let reported = match change {
        Change::Transition { machine, to, on } => R::Transition(cluster::Transition {
            machine: machine.0.clone(),
            to: phase(*to).into(),
            on: on.0.clone(),
        }),
        Change::Whole { layer: whole, .. } => match layer(whole) {
            Some(name) => R::Whole(name),
            None => R::Kept(match whole {
                AnyLayer::State(point) => point.0.clone(),
                AnyLayer::Disk(_) | AnyLayer::Memory(_) => return Reporting::Unreported,
            }),
        },
        Change::Frozen { volume, live } => R::Frozen(cluster::reported::Frozen {
            frozen: volume.0.clone(),
            live: live.0.clone(),
        }),
        Change::Here { layer, on } => R::Here(cluster::reported::Here {
            here: layer.0.clone(),
            on: on.0.clone(),
        }),
        Change::Gone { layer, on } => R::Gone(cluster::reported::Gone {
            gone: layer.0.clone(),
            on: on.0.clone(),
        }),
        Change::Kept { point, .. } => R::Kept(point.0.clone()),
        Change::Local { kept, agreed } => R::Local(cluster::reported::Local {
            layers: kept.iter().filter_map(layer).collect(),
            incarnation: agreed.0,
            sequence: agreed.1,
        }),
        Change::DiskReady { disk, size, says } => R::Ready(cluster::ReadyDisk {
            disk: disk.0.clone(),
            size: *size,
            says: says.clone(),
        }),
        Change::DiskFailed { disk, why } => R::Failed(cluster::reported::Failed {
            failed: disk.0.clone(),
            why: why.clone(),
        }),
        Change::DiskWaiting { disk, why } => R::DiskWaiting(cluster::reported::DiskWaiting {
            disk: disk.0.clone(),
            why: why.clone(),
        }),
        Change::Resolved { disk, digest } => R::Resolved(cluster::reported::Resolved {
            disk: disk.0.clone(),
            digest: digest.0.clone(),
        }),
        Change::Unreadable { layer, why } => R::Unreadable(cluster::reported::Unreadable {
            layer: layer.0.clone(),
            why: why.clone(),
        }),
        Change::Moved { machine, to, from } => R::Moved(cluster::reported::Moved {
            machine: machine.0.clone(),
            to: to.0.clone(),
            from: from.0.clone(),
        }),
        Change::Stayed {
            machine,
            why,
            doing,
            point,
        } => R::Stayed(cluster::reported::Stayed {
            machine: machine.0.clone(),
            why: why.clone(),
            doing: match doing {
                crate::state::Doing::Move => cluster::Doing::Move,
                crate::state::Doing::Hibernation => cluster::Doing::Hibernation,
            }
            .into(),
            at: None,
            point: point
                .as_ref()
                .map(|point| point.0.clone())
                .unwrap_or_default(),
        }),
        Change::Waiting { machine, why } => R::Waiting(cluster::reported::Waiting {
            machine: machine.0.clone(),
            why: why.clone(),
        }),
        Change::Taken {
            point,
            machine,
            taken,
        } => R::Taken(cluster::TakenHere {
            point: point.0.clone(),
            of: Some(cluster::Taken {
                memory: taken.memory.iter().map(memory_region).collect(),
                disks: taken
                    .disks
                    .iter()
                    .map(|disk| cluster::TakenDisk {
                        name: disk.name.0.clone(),
                        volume: disk.volume.0.clone(),
                    })
                    .collect(),
            }),
            machine: machine.0.clone(),
        }),
        Change::Regions { machine, regions } => R::Regions(cluster::Regions {
            machine: machine.0.clone(),
            are: regions.iter().map(memory_region).collect(),
        }),
        Change::GivenBack {
            layer: given,
            segments,
            by,
        } => R::GivenBack(cluster::reported::GivenBack {
            runs: Vec::new(),
            layer: layer(given),
            segments: segments
                .iter()
                .map(|(on, at)| cluster::SegmentAt {
                    on: on.0.clone(),
                    at: *at,
                })
                .collect(),
            node: by.0.clone(),
        }),
        Change::Dropped { volumes, by } => R::Dropped(cluster::reported::Dropped {
            node: by.0.clone(),
            volumes: volumes.iter().map(|volume| volume.0.clone()).collect(),
        }),
        Change::Pushed { .. } => return Reporting::Unreported,
    };
    let made_of = match change {
        Change::Whole { of: Some(of), .. } | Change::Kept { of: Some(of), .. } => {
            Some(cluster::Places {
                places: of
                    .iter()
                    .map(|(on, at)| cluster::SegmentAt {
                        on: on.0.clone(),
                        at: *at,
                    })
                    .collect(),
            })
        }
        _ => None,
    };
    Reporting::Reported(cluster::Reported {
        reported: Some(reported),
        made_of,
        ..Default::default()
    })
}

/// `reported` as a cluster on `rules` can read it: the places of a whole
/// travel only once the fourth rules are agreed, since a node of a build
/// before them would drop them without a word.
pub fn under(rules: u32, mut reported: cluster::Reported) -> cluster::Reported {
    if rules < 4 {
        reported.made_of = None;
    }
    reported
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wholes_places_travel_only_once_the_fourth_rules_are_agreed() {
        let whole = |of: Option<Vec<(crate::names::PoolVolumeName, u64)>>| {
            let Reporting::Reported(reported) = reporting(&Change::Whole {
                layer: AnyLayer::Disk("v-1".into()),
                of,
            }) else {
                panic!("a whole is reported");
            };
            reported
        };
        let named = whole(Some(vec![
            ("storage-1".into(), 0),
            ("storage-1".into(), 64 << 20),
        ]));
        let places = Some(cluster::Places {
            places: vec![
                cluster::SegmentAt {
                    on: "storage-1".into(),
                    at: 0,
                },
                cluster::SegmentAt {
                    on: "storage-1".into(),
                    at: 64 << 20,
                },
            ],
        });
        assert_eq!(under(4, named.clone()).made_of, places);
        assert_eq!(under(3, named.clone()).made_of, None);
        assert_eq!(under(3, named.clone()).reported, named.reported);
        assert_eq!(
            under(4, whole(None)).made_of,
            None,
            "a storage server that does not know them all names none"
        );
        let Reporting::Reported(kept) = reporting(&Change::Kept {
            point: "p".into(),
            of: Some(vec![("storage-1".into(), 0)]),
        }) else {
            panic!("a kept state is reported");
        };
        assert_eq!(
            under(4, kept.clone()).made_of.map(|of| of.places.len()),
            Some(1),
            "a point's kept state names its places as a whole layer does"
        );
        assert_eq!(under(3, kept).made_of, None);
    }

    #[test]
    fn a_point_taken_names_the_machine_it_was_taken_of() {
        let Reporting::Reported(reported) = reporting(&Change::Taken {
            point: "m.sleep".into(),
            machine: "m".into(),
            taken: crate::state::Taken {
                on: "worker-0".into(),
                state: crate::state::Saved(Vec::new()),
                memory: Vec::new(),
                disks: Vec::new(),
            },
        }) else {
            panic!("a taken point is reported");
        };
        let Some(cluster::reported::Reported::Taken(taken)) = reported.reported else {
            panic!("as taken");
        };
        assert_eq!(
            (taken.point.as_str(), taken.machine.as_str()),
            ("m.sleep", "m")
        );
    }

    #[test]
    fn segments_given_back_are_reported_with_the_node_that_held_them() {
        let Reporting::Reported(reported) = reporting(&Change::GivenBack {
            layer: AnyLayer::Disk("v-0".into()),
            segments: vec![("storage-1".into(), 64 << 20)],
            by: "worker-0".into(),
        }) else {
            panic!("segments given back are reported");
        };
        let Some(cluster::reported::Reported::GivenBack(given)) = reported.reported else {
            panic!("as given back");
        };
        assert_eq!(given.node, "worker-0");
        assert_eq!(
            given.segments,
            vec![cluster::SegmentAt {
                on: "storage-1".into(),
                at: 64 << 20
            }]
        );
        assert_eq!(given.layer, layer(&AnyLayer::Disk("v-0".into())));
    }

    #[test]
    fn what_the_worker_saw_is_reported_as_the_cluster_names_it() {
        let Reporting::Reported(reported) = reporting(&Change::Transition {
            machine: "m".into(),
            to: Phase::Hibernated,
            on: "worker-0".into(),
        }) else {
            panic!("a transition is reported");
        };
        assert_eq!(
            reported.reported,
            Some(cluster::reported::Reported::Transition(
                cluster::Transition {
                    machine: "m".into(),
                    to: Wire::Hibernated.into(),
                    on: "worker-0".into(),
                }
            ))
        );
        assert!(matches!(
            reporting(&Change::Whole {
                layer: AnyLayer::State("p".into()),
                of: None,
            }),
            Reporting::Reported(cluster::Reported {
                reported: Some(cluster::reported::Reported::Whole(cluster::StoredLayerName {
                    name: Some(cluster::stored_layer_name::Name::State(point))
                })),
                ..
            }) if point == "p"
        ));
        assert!(matches!(
            reporting(&Change::Regions {
                machine: "m".into(),
                regions: Vec::new()
            }),
            Reporting::Reported(cluster::Reported {
                reported: Some(cluster::reported::Reported::Regions(_)),
                ..
            })
        ));
        assert!(matches!(
            reporting(&Change::Resolved {
                disk: "dsk_a".into(),
                digest: "sha256:ab".into(),
            }),
            Reporting::Reported(cluster::Reported {
                reported: Some(cluster::reported::Reported::Resolved(cluster::reported::Resolved { disk, digest })),
                ..
            }) if disk == "dsk_a" && digest == "sha256:ab"
        ));
        assert!(matches!(
            reporting(&Change::Unreadable {
                layer: "image-ab-1".into(),
                why: "two segments are its Map segment 0".into(),
            }),
            Reporting::Reported(cluster::Reported {
                reported: Some(cluster::reported::Reported::Unreadable(cluster::reported::Unreadable { layer, why })),
                ..
            }) if layer == "image-ab-1" && why == "two segments are its Map segment 0"
        ));
        let segment = Placed {
            on: "pool".into(),
            at: 64,
            by: "worker-0".into(),
        };
        assert!(matches!(
            granted(&segment, &AnyLayer::Memory("own".into())),
            Reporting::Reported(_)
        ));
        assert!(matches!(
            granted(&segment, &AnyLayer::State("p".into())),
            Reporting::Reported(_)
        ));
    }

    #[test]
    fn a_local_report_says_where_its_worker_s_agreed_reports_stood() {
        let Reporting::Reported(reported) = reporting(&Change::Local {
            kept: vec![AnyLayer::Memory("m-1".into())],
            agreed: (3, 7),
        }) else {
            panic!("a Local is reported");
        };
        let Some(cluster::reported::Reported::Local(local)) = reported.reported else {
            panic!("a Local report");
        };
        assert_eq!((local.incarnation, local.sequence), (3, 7));
        assert_eq!(local.layers.len(), 1);
    }
}
