use tokio::sync::mpsc::unbounded_channel;
use virtax_machine::VolumeName;

use super::Link;
use crate::engine::{AnyLayer, LayerName, Told};

/// What a worker opening the link hears, as (kind, volume, live) for the
/// volumes' tells.
fn heard_on_open(link: &Link) -> Vec<(&'static str, String, String)> {
    let (out, mut heard) = unbounded_channel();
    link.open(out);
    let mut said = Vec::new();
    while let Ok(Ok(answer)) = heard.try_recv() {
        let Some(crate::talk_answer::Said::Told(crate::Told { told: Some(told) })) = answer.said
        else {
            continue;
        };
        match told {
            crate::told::Told::Warm(warm) => said.push(("warm", warm.volume, String::new())),
            crate::told::Told::Dropped(dropped) => {
                said.push(("dropped", dropped.volume, String::new()))
            }
            crate::told::Told::Frozen(frozen) => said.push(("frozen", frozen.volume, frozen.live)),
            crate::told::Told::Followed(followed) => {
                said.push(("followed", followed.volume, String::new()))
            }
            _ => {}
        }
    }
    said
}

fn volume(name: &str) -> VolumeName {
    VolumeName::from(name)
}

fn warm(name: &str) -> Told {
    Told::Warm {
        volume: volume(name),
        live: Some(LayerName::from(format!("{name}.1").as_str())),
        held: false,
    }
}

/// What a worker opening the link hears of each warm volume's live layer.
fn lives_on_open(link: &Link) -> Vec<(String, String)> {
    let (out, mut listening) = unbounded_channel();
    link.open(out);
    let mut lives = Vec::new();
    while let Ok(Ok(answer)) = listening.try_recv() {
        let Some(crate::talk_answer::Said::Told(crate::Told { told: Some(told) })) = answer.said
        else {
            continue;
        };
        if let crate::told::Told::Warm(warm) = told {
            lives.push((warm.volume, warm.live));
        }
    }
    lives
}

#[test]
fn a_worker_opening_the_link_hears_each_warm_volumes_live_layer_as_it_is_now() {
    let link = Link::new();
    link.tell(warm("frozen"));
    link.tell(Told::Frozen {
        volume: volume("frozen"),
        live: LayerName::from("frozen.2"),
        top: Some(LayerName::from("frozen.1")),
    });
    link.tell(warm("plain"));
    assert_eq!(
        lives_on_open(&link),
        vec![
            (String::from("frozen"), String::from("frozen.2")),
            (String::from("plain"), String::from("plain.1")),
        ],
        "the layer of its last freeze, else the one it was warmed with"
    );
}

#[test]
fn a_worker_opening_the_link_again_hears_nothing_of_a_volume_dropped_here_and_only_the_present_holding_of_one_that_came_back()
 {
    let link = Link::new();
    let (out, _listening) = unbounded_channel();
    link.open(out);
    link.tell(warm("gone"));
    link.tell(Told::Frozen {
        volume: volume("gone"),
        live: LayerName::from("gone.2"),
        top: Some(LayerName::from("gone.1")),
    });
    link.tell(Told::Dropped(volume("gone")));
    link.tell(warm("back"));
    link.tell(Told::Frozen {
        volume: volume("back"),
        live: LayerName::from("back.2"),
        top: Some(LayerName::from("back.1")),
    });
    link.tell(Told::Dropped(volume("back")));
    link.tell(warm("back"));
    link.tell(warm("here"));
    link.tell(Told::Frozen {
        volume: volume("here"),
        live: LayerName::from("here.2"),
        top: Some(LayerName::from("here.1")),
    });

    let heard = heard_on_open(&link);
    assert!(
        heard.iter().all(|(_, volume, _)| volume != "gone"),
        "a volume that moved away is not told again, neither its freeze nor its drop: {heard:?}"
    );
    assert!(
        heard.contains(&("warm", String::from("back"), String::new()))
            && !heard
                .iter()
                .any(|(kind, volume, _)| volume == "back" && *kind != "warm"),
        "a volume that moved away and came back with no freeze since is told warm and nothing of its earlier holding: {heard:?}"
    );
    assert!(
        heard.contains(&("frozen", String::from("here"), String::from("here.2"))),
        "a freeze of the present holding is told again: {heard:?}"
    );
}

#[test]
fn a_drop_told_while_no_worker_listened_is_told_to_the_next_worker_once() {
    let link = Link::new();
    link.tell(warm("left"));
    link.tell(Told::Dropped(volume("left")));
    let first = heard_on_open(&link);
    assert_eq!(
        first,
        vec![("dropped", String::from("left"), String::new())],
        "a drop nobody heard is told to the next worker"
    );
    let again = heard_on_open(&link);
    assert!(
        again.is_empty(),
        "a drop told once is not told again: {again:?}"
    );
}

/// The kinds of the tells a worker opening the link hears.
fn kinds_on_open(link: &Link) -> Vec<&'static str> {
    let (out, mut heard) = unbounded_channel();
    link.open(out);
    let mut kinds = Vec::new();
    while let Ok(Ok(answer)) = heard.try_recv() {
        if let Some(crate::talk_answer::Said::Told(crate::Told { told: Some(told) })) = answer.said
        {
            // Told first on every link; not what these tests count.
            if matches!(told, crate::told::Told::Deleting(_)) {
                continue;
            }
            kinds.push(match told {
                crate::told::Told::Pushed(_) => "pushed",
                crate::told::Told::GivenBack(_) => "given back",
                crate::told::Told::Here(_) => "here",
                crate::told::Told::Fetched(_) => "fetched",
                _ => "other",
            });
        }
    }
    kinds
}

#[test]
fn what_only_the_cluster_needed_and_heard_and_layers_forgotten_here_are_not_told_again() {
    let link = Link::new();
    let (out, _listening) = unbounded_channel();
    link.open(out);
    link.tell(Told::Pushed {
        layer: LayerName::from("heard.1"),
        through: 4096,
        end: 4096,
    });
    link.tell(Told::GivenBack {
        layer: crate::engine::AnyLayer::Disk(LayerName::from("heard.1")),
        segments: vec![(crate::engine::PoolName::from("pool-a"), 0)],
    });
    let memory = virtax_host_module::MemoryLayerName::try_from("m-1").expect("a name");
    link.tell(Told::Here(memory.clone()));
    link.forgot(&[AnyLayer::Memory(memory)]);
    let kinds = kinds_on_open(&link);
    assert!(
        !kinds.contains(&"pushed") && !kinds.contains(&"given back") && !kinds.contains(&"here"),
        "nothing heard by the cluster already, and no layer forgotten here, is told again: {kinds:?}"
    );
}

#[test]
fn what_only_the_cluster_needed_and_nobody_heard_is_told_to_the_next_worker_once() {
    let link = Link::new();
    link.tell(Told::Pushed {
        layer: LayerName::from("unheard.1"),
        through: 8192,
        end: 8192,
    });
    assert_eq!(kinds_on_open(&link), vec!["pushed"]);
}

#[test]
fn a_fetched_state_a_worker_heard_is_not_told_again_and_one_nobody_heard_is() {
    let link = Link::new();
    let (out, listening) = unbounded_channel();
    link.open(out);
    link.tell(Told::Fetched {
        point: crate::engine::PointId::from("heard"),
        state: vec![1; 4096],
        seen: None,
    });
    drop(listening);
    link.tell(Told::Fetched {
        point: crate::engine::PointId::from("unheard"),
        state: vec![2; 4096],
        seen: None,
    });
    assert_eq!(
        kinds_on_open(&link),
        vec!["fetched"],
        "only the state nobody heard is told on the next link"
    );
}

#[test]
fn a_layer_of_memory_brought_that_a_worker_heard_is_not_told_again() {
    let link = Link::new();
    let (out, listening) = unbounded_channel();
    link.open(out);
    let layer = |name: &str| virtax_host_module::MemoryLayerName::try_from(name).expect("a name");
    link.tell(Told::Here(layer("heard-1")));
    drop(listening);
    link.tell(Told::Here(layer("unheard-1")));
    assert_eq!(
        kinds_on_open(&link),
        vec!["here"],
        "only the layer nobody heard is told on the next link: the host module knows what it holds"
    );
}

/// How many times a worker opening the link hears that a layer is whole.
fn wholes_on_open(link: &Link) -> usize {
    let (out, mut heard) = unbounded_channel();
    link.open(out);
    let mut wholes = 0;
    while let Ok(Ok(answer)) = heard.try_recv() {
        if let Some(crate::talk_answer::Said::Told(crate::Told {
            told: Some(crate::told::Told::Whole(_)),
        })) = answer.said
        {
            wholes += 1;
        }
    }
    wholes
}

#[test]
fn a_disk_layer_whole_a_worker_heard_is_told_on_every_link_until_it_is_forgotten_here() {
    let link = Link::new();
    let (out, _listening) = unbounded_channel();
    link.open(out);
    link.tell(Told::Whole {
        layer: crate::engine::AnyLayer::Disk(LayerName::from("frozen.1")),
        of: None,
    });
    assert_eq!(
        wholes_on_open(&link),
        1,
        "the worker that heard it may have stopped before the cluster agreed it"
    );
    assert_eq!(wholes_on_open(&link), 1, "and the next one too");
    link.forgot(&[AnyLayer::Disk(LayerName::from("frozen.1"))]);
    assert_eq!(
        wholes_on_open(&link),
        0,
        "a layer forgotten here is not told whole"
    );
}

/// The kinds of what a worker opening the link hears, whole and kept too.
fn order_on_open(link: &Link) -> Vec<&'static str> {
    let (out, mut heard) = unbounded_channel();
    link.open(out);
    let mut kinds = Vec::new();
    while let Ok(Ok(answer)) = heard.try_recv() {
        if let Some(crate::talk_answer::Said::Told(crate::Told { told: Some(told) })) = answer.said
        {
            // Told first on every link; not what these tests count.
            if matches!(told, crate::told::Told::Deleting(_)) {
                continue;
            }
            kinds.push(match told {
                crate::told::Told::GivenBack(_) => "given back",
                crate::told::Told::Whole(_) => "whole",
                crate::told::Told::Kept(_) => "kept",
                _ => "other",
            });
        }
    }
    kinds
}

/// A save that ends while no worker listens gives back what it never wrote
/// and is whole (or its point kept): the next worker hears the give-back
/// first, so the whole, which seals every place held for the layer, never
/// seals those.
#[test]
fn a_finished_layers_give_back_is_told_before_its_whole_to_the_next_worker() {
    let link = Link::new();
    let memory = virtax_host_module::MemoryLayerName::try_from("m-saved").expect("a name");
    let point = crate::engine::PointId::from("pnt_kept");
    link.tell(Told::GivenBack {
        layer: crate::engine::AnyLayer::Memory(memory.clone()),
        segments: vec![(crate::engine::PoolName::from("pool-a"), 0)],
    });
    link.tell(Told::Whole {
        layer: crate::engine::AnyLayer::Memory(memory),
        of: None,
    });
    link.tell(Told::GivenBack {
        layer: crate::engine::AnyLayer::State(point.clone()),
        segments: vec![(crate::engine::PoolName::from("pool-a"), 1 << 26)],
    });
    link.tell(Told::Kept { point, of: None });
    assert_eq!(
        order_on_open(&link),
        vec!["given back", "given back", "whole", "kept"]
    );
}

/// A worker that heard a finished layer's give-back may have stopped before
/// the cluster agreed it: it is told again, before the whole, to every
/// worker that opens the link, until the layer is forgotten here. A disk's
/// give-back heard is not.
#[test]
fn a_finished_layers_give_back_heard_is_told_again_until_the_layer_is_forgotten() {
    let link = Link::new();
    let (out, _listening) = unbounded_channel();
    link.open(out);
    let memory = virtax_host_module::MemoryLayerName::try_from("m-heard").expect("a name");
    link.tell(Told::GivenBack {
        layer: crate::engine::AnyLayer::Memory(memory.clone()),
        segments: vec![(crate::engine::PoolName::from("pool-a"), 0)],
    });
    link.tell(Told::Whole {
        layer: crate::engine::AnyLayer::Memory(memory.clone()),
        of: None,
    });
    link.tell(Told::GivenBack {
        layer: crate::engine::AnyLayer::Disk(LayerName::from("live.1")),
        segments: vec![(crate::engine::PoolName::from("pool-a"), 1 << 26)],
    });
    assert_eq!(order_on_open(&link), vec!["given back", "whole"]);
    assert_eq!(
        order_on_open(&link),
        vec!["given back", "whole"],
        "again on the next link"
    );
    link.forgot(&[AnyLayer::Memory(memory)]);
    assert!(
        order_on_open(&link).is_empty(),
        "nothing once the layer is forgotten here"
    );
}

/// A point's state kept, and what it gave back, are told on every link until
/// the worker says the cluster has no record of the point any more; then
/// never again, nor is a disk layer it names so.
#[test]
fn a_kept_state_is_told_on_every_link_until_the_point_is_forgotten() {
    let link = Link::new();
    let point = crate::engine::PointId::from("pnt_gone");
    link.tell(Told::GivenBack {
        layer: AnyLayer::State(point.clone()),
        segments: vec![(crate::engine::PoolName::from("pool-a"), 0)],
    });
    link.tell(Told::Kept {
        point: point.clone(),
        of: None,
    });
    link.tell(Told::Whole {
        layer: AnyLayer::Disk(LayerName::from("removed.1")),
        of: None,
    });
    for _ in 0..2 {
        assert_eq!(
            order_on_open(&link),
            vec!["given back", "whole", "kept"],
            "told again on every link while the cluster may not have it"
        );
    }
    link.forgot(&[
        AnyLayer::State(point),
        AnyLayer::Disk(LayerName::from("removed.1")),
    ]);
    assert_eq!(
        order_on_open(&link),
        Vec::<&str>::new(),
        "a point and a layer forgotten are told of no more"
    );
}

fn followed(name: &str) -> Told {
    Told::Followed {
        volume: volume(name),
        followed: crate::engine::Followed {
            at: 4096,
            seq: 1,
            ready: true,
        },
    }
}

#[test]
fn a_worker_opening_the_link_again_hears_every_volume_still_followed_here_and_no_other() {
    let link = Link::new();
    let (out, _heard) = unbounded_channel();
    link.open(out);
    link.tell(followed("followed"));
    link.tell(followed("unfollowed"));
    link.tell(followed("taken over"));
    link.unfollowed(&volume("unfollowed"));
    link.tell(warm("taken over"));
    let followed_only = |heard: Vec<(&'static str, String, String)>| -> Vec<String> {
        heard
            .into_iter()
            .filter(|(kind, _, _)| *kind == "followed")
            .map(|(_, volume, _)| volume)
            .collect()
    };
    assert_eq!(
        followed_only(heard_on_open(&link)),
        vec![String::from("followed")],
        "a worker restarted while its storage server ran knows what it still follows, so that it stops following what no machine coming to it has"
    );
    assert_eq!(
        followed_only(heard_on_open(&link)),
        vec![String::from("followed")],
        "on every link, until it is no longer followed"
    );
}

/// What a worker opening the link hears first: the segments of the orders
/// to delete still being carried out here, none or some, before any question
/// is asked again; once told deleted, they are no longer named.
#[test]
fn a_worker_opening_the_link_hears_first_what_is_still_being_deleted() {
    let link = Link::new();
    let first = |link: &Link| {
        let (out, mut heard) = unbounded_channel();
        link.open(out);
        match heard.try_recv() {
            Ok(Ok(crate::TalkAnswer {
                said:
                    Some(crate::talk_answer::Said::Told(crate::Told {
                        told: Some(crate::told::Told::Deleting(deleting)),
                    })),
            })) => deleting
                .segments
                .into_iter()
                .map(|segment| (segment.on, segment.at))
                .collect::<Vec<_>>(),
            other => panic!("the first word is what is being deleted: {other:?}"),
        }
    };
    assert_eq!(first(&link), Vec::new(), "none, said all the same");
    let pool = crate::engine::PoolName::from("bucket-a");
    link.deleting(&[(pool.clone(), 64 << 20), (pool.clone(), 0)]);
    assert_eq!(
        first(&link),
        vec![
            (String::from("bucket-a"), 0),
            (String::from("bucket-a"), 64 << 20)
        ]
    );
    link.tell(Told::Deleted(vec![(pool.clone(), 64 << 20)]));
    assert_eq!(first(&link), vec![(String::from("bucket-a"), 0)]);
}

/// An order to delete begun while a worker listens is told to it at once,
/// with everything still being deleted: a worker of a conversation that
/// began before the order was read hears it all the same.
#[test]
fn a_delete_begun_while_a_worker_listens_is_told_to_it_at_once() {
    let link = Link::new();
    let (out, mut heard) = unbounded_channel();
    link.open(out);
    while heard.try_recv().is_ok() {}
    let pool = crate::engine::PoolName::from("bucket-a");
    link.deleting(&[(pool.clone(), 0)]);
    link.deleting(&[(pool, 64 << 20)]);
    let mut last = None;
    while let Ok(Ok(crate::TalkAnswer {
        said:
            Some(crate::talk_answer::Said::Told(crate::Told {
                told: Some(crate::told::Told::Deleting(deleting)),
            })),
    })) = heard.try_recv()
    {
        last = Some(
            deleting
                .segments
                .into_iter()
                .map(|segment| (segment.on, segment.at))
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(
        last,
        Some(vec![
            (String::from("bucket-a"), 0),
            (String::from("bucket-a"), 64 << 20)
        ])
    );
}

/// While an order to delete runs, what is still being deleted is said again
/// to the worker listening; nothing is said when nothing is.
#[test]
fn what_is_still_being_deleted_is_said_again_while_it_runs() {
    let link = Link::new();
    let (out, mut heard) = unbounded_channel();
    link.open(out);
    while heard.try_recv().is_ok() {}
    link.still_deleting();
    assert!(
        heard.try_recv().is_err(),
        "nothing being deleted: nothing said"
    );
    let pool = crate::engine::PoolName::from("bucket-a");
    link.deleting(&[(pool.clone(), 0)]);
    while heard.try_recv().is_ok() {}
    link.still_deleting();
    assert!(matches!(
        heard.try_recv(),
        Ok(Ok(crate::TalkAnswer {
            said: Some(crate::talk_answer::Said::Told(crate::Told {
                told: Some(crate::told::Told::Deleting(_)),
            })),
        }))
    ));
    link.tell(Told::Deleted(vec![(pool, 0)]));
    while heard.try_recv().is_ok() {}
    link.still_deleting();
    assert!(heard.try_recv().is_err(), "told deleted: nothing more said");
}

/// The frozen layers a worker opening the link hears hold nothing.
fn empties_on_open(link: &Link) -> Vec<String> {
    let (out, mut heard) = unbounded_channel();
    link.open(out);
    let mut empty = Vec::new();
    while let Ok(Ok(answer)) = heard.try_recv() {
        if let Some(crate::talk_answer::Said::Told(crate::Told {
            told: Some(crate::told::Told::Empty(told)),
        })) = answer.said
        {
            empty.extend(told.layers);
        }
    }
    empty
}

#[test]
fn a_layer_told_to_hold_nothing_is_told_on_every_link_until_it_is_forgotten_here() {
    let link = Link::new();
    link.tell(Told::Empty(vec![LayerName::from("v-1")]));
    link.tell(Told::Empty(vec![LayerName::from("w-3")]));
    assert_eq!(
        empties_on_open(&link),
        vec!["v-1", "w-3"],
        "a worker that missed it hears it"
    );
    assert_eq!(
        empties_on_open(&link),
        vec!["v-1", "w-3"],
        "and the next one too"
    );
    link.forgot(&[AnyLayer::Disk(LayerName::from("v-1"))]);
    assert_eq!(
        empties_on_open(&link),
        vec!["w-3"],
        "a layer forgotten here is not told again"
    );
}

/// The unfinished merges each Sizes a worker opening the link hears.
fn unfinished_heard(link: &Link) -> Vec<Vec<String>> {
    let (out, mut heard) = unbounded_channel();
    link.open(out);
    let mut said = Vec::new();
    while let Ok(Ok(answer)) = heard.try_recv() {
        if let Some(crate::talk_answer::Said::Told(crate::Told {
            told: Some(crate::told::Told::Sizes(sizes)),
        })) = answer.said
        {
            said.push(
                sizes
                    .unfinished_merges
                    .into_iter()
                    .map(|merge| merge.into)
                    .collect(),
            );
        }
    }
    said
}

/// A Sizes told again on a new conversation names the merges unfinished
/// as the engine has them then, not as they were when the sizes were told.
#[test]
fn every_conversation_hears_the_unfinished_merges_as_they_are_as_it_opens() {
    let link = Link::new();
    let now = std::sync::Arc::new(std::sync::Mutex::new(vec!["v.m1".to_owned()]));
    let engine = std::sync::Arc::clone(&now);
    link.unfinished_merges_from(Box::new(move || {
        engine
            .lock()
            .expect("the list")
            .iter()
            .map(|into| crate::UnfinishedMerge {
                volume: "v".to_owned(),
                run: vec!["v-1".to_owned(), "v-2".to_owned()],
                into: into.clone(),
            })
            .collect()
    }));
    link.sizes([("p0".to_owned(), (1 << 30, false))]);
    assert_eq!(unfinished_heard(&link), vec![vec!["v.m1".to_owned()]]);
    now.lock().expect("the list").clear();
    assert_eq!(unfinished_heard(&link), vec![Vec::<String>::new()]);
}
