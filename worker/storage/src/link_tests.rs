use tokio::sync::mpsc::unbounded_channel;
use virtax_machine::VolumeName;

use super::Link;
use crate::engine::{LayerName, Told};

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
    });
    link.tell(Told::Dropped(volume("gone")));
    link.tell(warm("back"));
    link.tell(Told::Frozen {
        volume: volume("back"),
        live: LayerName::from("back.2"),
    });
    link.tell(Told::Dropped(volume("back")));
    link.tell(warm("back"));
    link.tell(warm("here"));
    link.tell(Told::Frozen {
        volume: volume("here"),
        live: LayerName::from("here.2"),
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
    link.forgot(&[crate::engine::LocalLayer::Memory(memory)]);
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
    link.tell(Told::Whole(crate::engine::AnyLayer::Disk(LayerName::from(
        "frozen.1",
    ))));
    assert_eq!(
        wholes_on_open(&link),
        1,
        "the worker that heard it may have stopped before the cluster agreed it"
    );
    assert_eq!(wholes_on_open(&link), 1, "and the next one too");
    link.forgot(&[crate::engine::LocalLayer::Disk(LayerName::from("frozen.1"))]);
    assert_eq!(
        wholes_on_open(&link),
        0,
        "a layer forgotten here is not told whole"
    );
}
